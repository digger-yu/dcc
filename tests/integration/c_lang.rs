// included from tests/integration.rs — not a standalone cargo target

#[test]
fn unknown_typedef_is_not_coerced_to_int() {
    let output =
        run_syntax_test("unknown-type", "missing_typedef value;\nint main(void) { return 0; }\n");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown type or typedef"));
}

#[test]
fn s128_typedef_with_attribute_parses() {
    let output = run_syntax_test(
        "s128-typedef",
        "typedef __signed__ __int128 __s128 __attribute__((aligned(16)));\n\
         typedef __s128 s128;\n\
         int main(void) { s128 x = 0; (void)x; return 0; }\n",
    );
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn struct_comma_separated_field_declarators_parse() {
    let output = run_syntax_test(
        "struct-comma-fields",
        "struct list_head { struct list_head *next, *prev; };\n\
         struct hlist_node { struct hlist_node *next, **pprev; };\n\
         struct ids { unsigned short vendor, device; };\n\
         int main(void) { return 0; }\n",
    );
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// 数组到指针衰减: `*(arr + n)` 与 `arr[n]` 等价.
/// libdecnumber 的 decBasic.c 在外层 `uInt div[]` 之内的内层块又写
/// `uint64_t div = ...` 与 `*(bcdar + n) = ...` 都依赖此语义.
#[test]
fn array_decay_and_nested_block_redecl_compile() {
    let (output, object) = run_object_test(
        "array-decay-nested-redecl",
        "int dec_to_packed(int df, int *exp, int *packed) {\n\
             int bcdar[9];\n\
             int *ip = bcdar, *op = packed;\n\
             for (int i = 0; i < 9; i++) bcdar[i] = i;\n\
             {\n\
                 unsigned long div = (unsigned long)df;\n\
                 int mul = (int)(div / 3);\n\
                 *(bcdar + 1) = (int)(div & 0xff);\n\
                 *(bcdar + 1 + 1) = (int)((div >> 8) & 0xff);\n\
                 (void)mul;\n\
             }\n\
             *exp = 0;\n\
             return 0;\n\
         }\n",
    );
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let size = fs::metadata(&object).expect("object was emitted").len();
    assert!(size > 64, "ELF object should contain generated code");
    let _ = fs::remove_file(object);
}

#[test]
fn enum_trailing_comma_parses() {
    let output = run_syntax_test(
        "enum-trailing-comma",
        "enum jump_label_type {\n\
         \tJUMP_LABEL_NOP = 0,\n\
         \tJUMP_LABEL_JMP,\n\
         };\n\
         int main(void) { return 0; }\n",
    );
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn struct_function_pointer_field_parses() {
    let output = run_syntax_test(
        "struct-func-ptr-field",
        "struct dmi_system_id;\n\
         struct dmi_system_id {\n\
             int (*callback)(const struct dmi_system_id *);\n\
             const char *ident;\n\
         };\n\
         int main(void) { return 0; }\n",
    );
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn extern_comma_array_declarators_parse() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-comma-arr-{}.c", std::process::id()));
    let source = "\
typedef int entry_t;\n\
extern entry_t __start[], __end[];\n\
int main(void) { return 0; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fsyntax-only"])
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(source_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn gnu_case_range_switch_compiles() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-case-range-{}.c", std::process::id()));
    let out_path = dir.join(format!("dcc-case-range-{}.o", std::process::id()));
    let source = "\
int classify(int c) {\n\
    switch (c) {\n\
    case '0' ... '9': return 1;\n\
    default: return 0;\n\
    }\n\
}\n\
int main(void) { return classify('5'); }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&out_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(out_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// GNU case range 的 `...` 紧贴操作数时（`case 5...7:`、宏展开成 `1...3`），
/// 数字扫描不能把 `5...` 吞成浮点 `5.`。内核 `sound/soc/codecs/max98388.c`
/// 就是 `case MAX98388_R2004_INT_STATE1... MAX98388_R2005_INT_STATE2:` 这种写法。
#[test]
#[cfg(unix)]
fn gnu_case_range_adjacent_ellipsis_compiles_and_runs() {
    let src = r#"
#define LO 1
#define HI 3
static int f(int x)
{
	switch (x) {
	case LO...HI: return 1;
	case 5...7: return 2;
	case 0x10...0x12: return 3;
	default: return 0;
	}
}
int main(void)
{
	if (f(2) != 1) return 1;
	if (f(4) != 0) return 2;
	if (f(6) != 2) return 3;
	if (f(0x11) != 3) return 4;
	return 0;
}
"#;
    let (out, exe) = run_compile_and_run("case-range-adjacent", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "case range adjacent compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "case range adjacent run failed (rc={rc})");
}

/// `__builtin_memmove` 必须按 memmove 语义处理重叠区间（内核 FORTIFY 的
/// `memmove()` 宏最终就落到这个 builtin）。dcc 曾把它与 memcpy 共用正向
/// `rep movsb`：dst > src 重叠时源头部被反复写入目标，`mm/memblock.c` 的
/// `memmove(rgn + 1, rgn, …)` 因此把同一个 region 复制成多份并触发
/// `BUG_ON(this->base + this->size > next->base)`，卡死 PVH 启动。
#[test]
fn builtin_memmove_handles_overlap() {
    let source = include_str!("../fixtures/c/memmove_overlap.c");
    let (out, exe) = run_compile_and_run("builtin-memmove-overlap", source);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "memmove-overlap compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "overlapping __builtin_memmove produced wrong bytes (rc={rc})");
}

// execute/20020411-1.c: d[0] = foo(); 得 0.0 -1.0
#[test]
#[cfg(unix)]
fn complex_assign_to_non_ident_lvalue_converts_each_component_once() {
    let src = r#"
struct W { __complex__ double c; };
__complex__ double d[2];
__complex__ float fl[2];

int main(void)
{
	__complex__ float r;
	__real__ r = 1.5f;
	__imag__ r = -2.5f;
	__complex__ double q;
	__real__ q = 3.5;
	__imag__ q = 4.5;
	struct W w;
	__complex__ double *p = d;

	d[0] = r;                              /* 数组元素, float -> double */
	if (__real__ d[0] != 1.5 || __imag__ d[0] != -2.5) return 1;
	w.c = r;                               /* 成员, float -> double */
	if (__real__ w.c != 1.5 || __imag__ w.c != -2.5) return 2;
	*p = r;                                /* 解引用, float -> double */
	if (__real__ d[0] != 1.5 || __imag__ d[0] != -2.5) return 3;
	fl[1] = q;                             /* 反方向: double -> float */
	if (__real__ fl[1] != 3.5f || __imag__ fl[1] != 4.5f) return 4;
	d[1] = r;
	if (__real__ d[1] != 1.5 || __imag__ d[1] != -2.5) return 5;
	return 0;
}
"#;
    let (out, exe) = run_compile_and_run("complex-assign-non-ident-lvalue", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "complex assign compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(
        rc, 0,
        "complex assignment to array element/member/deref corrupted a component (rc={rc})"
    );
}

/// 宏体里的 `##` 只应作为拼接运算符出现在**字面量之外**。`handle_paste` 是按
/// 文本处理的（不依赖 token 化），若在字符串里搜 `##`，就会把内核
/// `dev_dbg(dev, "## %s: ...\n", ...)` 这类格式串撕碎
/// （`sound/soc/codecs/tlv320aic31xx.c` 的 E0001）。
#[test]
#[cfg(unix)]
fn paste_operator_ignores_double_hash_inside_string_literal() {
    let src = r###"
#define __dynamic_dev_dbg(dev, fmt, ...) my_dbg(dev, fmt, ##__VA_ARGS__)
#define dynamic_dev_dbg(dev, fmt, ...) \
	__dynamic_dev_dbg(dev, fmt, ##__VA_ARGS__)
#define dev_dbg(dev, fmt, ...) dynamic_dev_dbg(dev, fmt, ##__VA_ARGS__)
static const char *seen;
static int my_dbg(const char *dev, const char *fmt, ...)
{
	seen = fmt;
	return 0;
}
int main(void)
{
	int v = 0x5a;
	dev_dbg("dev", "## %s: fmt = 0x%x\n", __func__, v);
	/* 格式串必须完整保留：以 "## " 开头、以 "\n" 结尾 */
	if (seen[0] != '#' || seen[1] != '#' || seen[2] != ' ') return 1;
	if (seen[3] != '%' || seen[4] != 's') return 2;
	return 0;
}
"###;
    let (out, exe) = run_compile_and_run("paste-in-string", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "paste-in-string compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "## inside string literal was treated as paste op (rc={rc})");
}

/// Switch/case range comparison correctness:
/// Bug 1: gen_expr clobbers rcx (switch value register) when evaluating
///         case expressions containing shifts or other rcx-using ops.
/// Bug 2: range comparison used signed jl/jg for unsigned switch values,
///         causing incorrect matching for values above INT_MAX.
#[test]
#[cfg(unix)]
fn switch_range_comparison_correctness() {
    let src = include_str!("../fixtures/c/switch_range_correctness.c");
    let (out, exe) = run_compile_and_run("switch-range-correctness", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "switch range correctness compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "switch range correctness test failed (rc={rc})");
}

/// `fs/ntfs3/super.c` 的写法：case 标签落在 if 的 then 块里，`} else` 在
/// case 体之后（GCC 允许，属于外层 switch）。真路径顺着 then 块落进 case 体；
/// 假路径只走 else 并跳过 body；switch 直接跳到该 case 也只走 body。
#[test]
#[cfg(unix)]
fn case_label_inside_if_then_block_with_else() {
    let src = r#"
static int f(int c, int x)
{
	int r = 0;
	switch (x) {
	case 1:
		if (c) {
			__attribute__((__fallthrough__));
		case 2:
			r |= 4;
		} else
			r ^= 0x40;
		break;
	case 3:
		r |= 8;
		break;
	}
	return r;
}
static int g(int c, int x)
{
	int r = 0;
	switch (x) {
	case 1:
		if (c) {
			__attribute__((__fallthrough__));
		case 2:
			r |= 4;
		}
		break;
	}
	return r;
}
int main(void)
{
	/* 无 else 的变体同理：假路径必须跳过落在 then 块里的 case 体。 */
	if (f(1, 1) != 4 || f(0, 1) != 0x40 || f(1, 2) != 4 || f(0, 2) != 4)
		return 1;
	if (f(0, 3) != 8 || f(0, 9) != 0)
		return 2;
	if (g(1, 1) != 4 || g(0, 1) != 0 || g(0, 2) != 4)
		return 3;
	return 0;
}
"#;
    let (out, exe) = run_compile_and_run("case-label-in-if-then", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "case-in-if compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "case-in-if semantics failed (rc={rc})");
}

#[test]
#[cfg(unix)]
fn indirect_call_assignment_preserves_lvalue_address() {
    let src = r#"
struct S { int (*fp)(void); int status; };
static int ret3(void) { return 3; }
int main(void) {
    struct S s;
    s.fp = ret3;
    s.status = 0;
    s.status = (*s.fp)();
    return s.status == 3 ? 0 : 1;
}
"#;
    let (out, exe) = run_compile_and_run("indirect-call-assign", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "indirect call assign compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "indirect call assignment failed (rc={rc})");
}

/// D80: 下标 / 解引用 / arrow 成员的基数要的是「那个指针表达式的值」，
/// 而不是「那个 lvalue 所在的地址」。夹具自校验（28 条 expect 全部来自 gcc
/// 直编实测常量），返回不一致的条数，因此与 gcc 直编一样必须是 0。
/// 改前 `(*gpp)[i]` 一族读侧静默错值、写侧偏移落在存放指针的位置上。
#[test]
#[cfg(unix)]
fn index_deref_base_uses_value_not_address() {
    let src = include_str!("../fixtures/c/d80_index_deref_base_value_vs_address.c");
    let (out, exe) = run_compile_and_run("d80-index-deref-base", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "D80 index/deref base compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "D80 index/deref base value-vs-address failed (rc={rc})");
}

/// D135: >8 字节聚合按值返回 (Integer-class `rax:rdx`) 的**返回端形态分发**。
/// 夹具自校验 (12 条 expect 全部来自 gcc 直编实测常量), 返回不一致的条数, 因此与
/// gcc 直编一样必须是 0。改前三条独立破口都是静默错值: no-op `Cast` 包装绕过正确臂
/// (`cast_ident`/`cast_deref`/`cast_member`)、初始化器硬编码 `-frame_size + 8` 槽
/// (`compound`/`cast_compound`)、catch-all 只认 VaArg 而把缓冲区地址当数据
/// (`stmtexpr`/`assign`/`cast_stmtexpr`)。返回端的剥壳口径 `ecl` 与
/// `rvalue_is_buffer_addr` / `agg_retval_src_is_init_form` 三个单一真源, 任一中和
/// 都会让本夹具翻红 (负向探针已实测)。
#[test]
#[cfg(unix)]
fn aggregate_return_delivery_routes_by_stripped_shape() {
    let src = include_str!("../fixtures/c/d135_agg_return_delivery.c");
    let (out, exe) = run_compile_and_run("d135-agg-return-delivery", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "D135 aggregate return delivery compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "D135 aggregate return delivery failed (rc={rc})");
}

/// D136: 尺寸 ∉ {1,2,4,8} 的聚合被**整体赋值**时的存储宽度分发, 以及
/// 「取源 / 结果值交付」两条轴在各站点上的归一。夹具十二组自校验 (① Deref ② Index
/// ③ 值语境与链式 ④ CompoundLit ⑤ 副作用单次求值 ⑥ Member 与具名局部锚点
/// ⑦ 内存返回作源 ⑧ 寄存器返回 >8 作源 ⑨ Member 形的结果值交付 (f9 返工)
/// ⑩ 非零奇步长 Index ⑪ 跨求值顺序 / 暂存落槽 / callee 解析 (f10 返工:
/// 目标地址的求值表达式含调用、非 lvalue 源自写暂存区踩邻居、函数指针变量
/// 被当链接期符号发 `call`) ⑫ 同类型 `Cast` 包复合字面量的左值形 (f11 返工:
/// CL 轴的剥壳口径收进真源之前, Ident / Index / Deref / 通用回退 四臂把临时槽
/// 地址当数据写), 观察点全部是 `gcc -std=gnu11 -O0` 直编实测常量, 所以这里
/// 同时要求 **stdout 逐字节与 gcc 一致** (奇尺寸的历史失效形态是越界写坏内存,
/// 只断言 dcc 自己 rc=0 拦不住「内部一致但与世不符」) 且退出码 0 (= FAILS 计数)。
#[test]
#[cfg(unix)]
fn aggregate_assign_store_width_and_delivery_axes_agree() {
    let src = include_str!("../fixtures/c/d136_agg_store_width.c");
    let code = run_gcc_cross_check("d136-agg-store-width", src);
    assert_eq!(code, 0, "D136 aggregate assign store width failed (rc={code})");
}

/// D152: **返回端** 「尺寸 <=8 的聚合以值交付」的形态分类必须问单一真源
/// `agg_retval_src_is_init_form` (内部先剥 no-op `Cast`)。旧写法在同一文件里留了
/// 一份**不剥壳**的 `matches!(e, CompoundLit | InitList)`, 于是
/// `return (struct S)(struct S){…}` 判假、不发那步「从 rax 地址回读值」的
/// `mov (%rax),%eax`, callee 把复合字面量临时槽的**栈地址**当返回值交出 (rc=0、
/// 0 警告)。夹具 41 条观察全部是 `gcc -O0 -std=gnu2x` 直编实测常量: gcc 侧 0 红,
/// 返工前件 **22 条 FAIL (rc=22)**, 修法后 0 红且 stdout 与 gcc 逐字节相同。
/// 尺寸轴上 12 字节的 `a12_{direct,wrapped}` 是 **>8 侧 (D135 已修) 不得扰动**
/// 的守卫形; 形态轴上 `*_direct` / `*_ident` 是历史即正确的对照。
#[test]
#[cfg(unix)]
fn small_aggregate_return_delivery_strips_noop_cast() {
    let src = include_str!("../fixtures/c/d152_ret_small_agg_stripped_shape.c");
    let code = run_gcc_cross_check("d152-ret-small-agg-stripped-shape", src);
    assert_eq!(code, 0, "D152 small aggregate return delivery failed (rc={code})");
}

/// D154: **块作用域**声明的聚合变量用复合字面量初始化时, 「这次初始化是否必须
/// 整块拷贝」必须问单一真源 `agg_assign_is_whole_copy`。后端为函数体顶层声明与内层块
/// 声明写了**两条**发射路径, 只有前者有复合字面量条款; `gen_block_item` 历史上自写
/// `ty.size() > 8` 阈值且**完全没有** CL 条款, 于是 `sizeof(S) <= 8` 的 struct/union 在
/// 内层块里 `struct S v = (struct S){…}` 落回标量 store 阶梯, 把 CL 临时槽的**栈地址**
/// 当数据存入变量 (ccrc=0、0 警告、runrc=0, 读数随 ASLR 变)。夹具 ①-⑪ 组共 75 处观察点
/// (循环体内那 2 处在三次迭代中各再跑一次, 运行期共 79 次比较), want 全部取自
/// `gcc -O0 -std=gnu2x -Wall -Wextra` 直编实测 (gcc 侧 FAILS=0), 返工前件
/// **59 条 FAIL (rc=59)**, 修法后 0 条且 stdout 与 gcc **逐字节相同** —— 失效形态是交出
/// 地址字节, 只断言 dcc 自身 rc 拦不住。⑪ 组钉的是本站修法的另一半增益: 内层块 × 奇尺寸 ×
/// **成员访问源** (`hs.m` / `p->m`), 七形在返工前件为栈残值、修法后与 gcc 逐字相同; 同形
/// 搬到**函数体顶层**实测仍坏 (已单独登记 D157, 不并入本站)。③ 组的 12/24 字节与
/// ⑩ 组的顶层裸形是**修前修后都必须绿**的守卫形 (顶层**裹壳**形是 D150, 按单站单根因
/// 纪律不放进本夹具)。
#[test]
#[cfg(unix)]
fn block_scope_decl_init_by_compound_lit_copies_whole() {
    let src = include_str!("../fixtures/c/d154_block_decl_init_compound_lit.c");
    let code = run_gcc_cross_check("d154-block-decl-init-compound-lit", src);
    assert_eq!(code, 0, "D154 block-scope decl init by compound literal failed (rc={code})");
}

#[test]
fn function_typedef_parses() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-fn-typedef-{}.c", std::process::id()));
    let source = "\
typedef int handler_t (void);\n\
typedef handler_t *handler_ptr;\n\
int main(void) { return 0; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fsyntax-only"])
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(source_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn restrict_parameter_parses() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-restrict-{}.c", std::process::id()));
    let out_path = dir.join(format!("dcc-restrict-{}.o", std::process::id()));
    let source = "\
void copy(char * __restrict dst, const char * __restrict src) {\n\
    dst[0] = src[0];\n\
}\n\
int main(void) { return 0; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&out_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(out_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn comma_pointer_declarators_parse() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-comma-ptr-{}.c", std::process::id()));
    let source = "\
void f(void) {\n\
    const char *name, *identifier;\n\
    (void)name;\n\
    (void)identifier;\n\
}\n\
int main(void) { return 0; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fsyntax-only"])
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(source_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn devtable_static_init_with_function_pointer() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-devtable-{}.c", std::process::id()));
    let out_path = dir.join(format!("dcc-devtable-{}.o", std::process::id()));
    let source = "\
struct devtable {\n\
    const char *device_id;\n\
    unsigned long id_size;\n\
    int (*do_entry)(const char *, void *, char *);\n\
};\n\
static int helper(const char *f, void *s, char *a) { (void)f; (void)s; (void)a; return 0; }\n\
static const struct devtable devtable[] = {\n\
    {\"hid\", 24, helper},\n\
};\n\
int main(void) { return devtable[0].id_size == 24 ? 0 : 1; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&out_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(out_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn stdbool_before_linux_stddef_enum_parses() {
    let dir = std::env::temp_dir();
    let hdr_dir = dir.join(format!("dcc-stddef-{}", std::process::id()));
    let linux_dir = hdr_dir.join("linux");
    fs::create_dir_all(&linux_dir).expect("create linux include dir");
    fs::write(linux_dir.join("stddef.h"), "enum {\n\tfalse = 0,\n\ttrue = 1\n};\n")
        .expect("write stddef stub");
    let source_path = dir.join(format!("dcc-stdbool-std-{}.c", std::process::id()));
    fs::write(
        &source_path,
        "#include <stdbool.h>\n#include \"linux/stddef.h\"\ntypedef _Bool _Bool;\nint main(void) { return false; }\n",
    )
    .expect("write source");
    // C23 档 gcc 自身也把 false/true 当关键字 ⇒ 这条头文件顺序测试钉在 C23 之前那一档。
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=gnu11", "-I"])
        .arg(&hdr_dir)
        .args(["-fsyntax-only"])
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_dir_all(hdr_dir);
    let _ = fs::remove_file(source_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// glibc string.h：`_Generic(0 ? ... : ..., const void *: ..., default: ...)`
/// 三元 else 不得吞掉 association 列表的逗号。
#[test]
fn generic_with_ternary_controlling_expr_compiles() {
    let source = include_str!("../fixtures/c/generic_tern.c");
    let (output, obj) = run_object_test("generic-ternary", source);
    let _ = fs::remove_file(obj);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// `_Generic` 指针按 pointee 精确匹配，char* 与 int* 不得互匹配。
#[test]
fn generic_pointer_precise_match_compiles() {
    let source = include_str!("../fixtures/c/generic_ptr.c");
    let (output, obj) = run_object_test("generic-pointer", source);
    let _ = fs::remove_file(obj);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// `_Generic` 的控制表达式是**文件作用域 const 数组**时，退化后的指针必须
/// 带元素上的 const（C11 6.3.2.1p3）。dcc 把数组声明的 const 记在
/// `VarDecl.quals`/`var_quals` 上，元素 TypeNode 本身不带；不把限定符并回
/// 元素类型就无法匹配 `const T *`。真现场：内核 `pack_fields()`
///（drivers/net/ethernet/intel/ice/ice_common.c）对
/// `static const struct packed_field_u8 xxx_fields[]` 做
/// `_Generic((fields), const struct packed_field_u8 *: pack_fields_u8, ...)`，
/// 报 `no matching generic selection`。
#[test]
#[cfg(unix)]
fn generic_const_array_control_decays_with_element_quals() {
    let (output, exe) = run_compile_and_run(
        "generic-const-array-decay",
        "struct f { int a; };\n\
         static const struct f ctbl[] = { { 1 } };\n\
         static struct f tbl[] = { { 2 } };\n\
         static int g(const struct f *p) { return p[0].a - 1; }\n\
         static int h(struct f *p) { return p[0].a + 5; }\n\
         int main(void) {\n\
             int a = _Generic(ctbl, const struct f *: g, struct f *: h)(ctbl);\n\
             int b = _Generic(tbl, const struct f *: g, struct f *: h)(tbl);\n\
             return (a == 0 && b == 7) ? 0 : 1;\n\
         }\n",
    );
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    let _ = fs::remove_file(exe);
    assert_eq!(rc, 0, "const 数组退化后的元素限定符丢了");
}

/// static_call 语句表达式 + 尾随调用: ({ ... ;; expr })()
#[test]
fn stmt_expr_trailing_call_compiles() {
    let source = include_str!("../fixtures/c/stmt_call.c");
    let (output, obj) = run_object_test("stmt-expr-call", source);
    let exists = obj.exists();
    let _ = fs::remove_file(obj);
    // 复钉（2026-11-07，机读两侧同量）：`({ …; (&函数指针); })()` 宿主交 «called object is not a function or function pointer»
    // 硬错且不落产物 ⇒ 这一形不是合法 GNU 写法，旧「编得过」那一读不许复活。
    assert!(
        !output.status.success(),
        "stmt-expr 尾调用宿主硬问: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!exists, "硬错之后不许留产物");
}

/// VM struct 的尺寸/成员偏移/数组 stride（含连续位域与二维数组）。
///
/// 三档优化都跑：-O0/-O1 走 AST 通道，-O2 额外覆盖内联把「含 VLA 字段的
/// struct 数组」当定长搬进 caller 的路径（`opt::type_has_vla_dim` 只看最外层
/// 维度时，sizeof 被 SSA 折成 4）。参考 gcc.dg 的 `loop-interchange-15`。
#[test]
fn vm_struct_bitfield_layout_runs() {
    let source = include_str!("../fixtures/c/vm_struct_bitfield.c");
    for flags in [&["-O0"][..], &["-O1"][..], &["-O2"][..]] {
        let (output, exe) = run_compile_and_run_flags("vm-struct-bitfield", source, flags);
        assert!(
            output.status.success(),
            "compile {flags:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let code = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(
            code, 0,
            "{flags:?}: VM struct layout check failed (exit code = first failing probe)"
        );
    }
}

/// 逗号分隔位域: u16 a:8, b:4, c:1（desc_struct 模式）
#[test]
fn bitfield_comma_separated_compiles() {
    let source = include_str!("../fixtures/c/bitfield.c");
    let (output, obj) = run_object_test("bitfield-comma", source);
    let _ = fs::remove_file(obj);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// 结构体空字段: struct { int a; ; }（lockdep class 宏）
#[test]
fn struct_empty_field_compiles() {
    let source = include_str!("../fixtures/c/struct_empty.c");
    let (output, obj) = run_object_test("struct-empty-field", source);
    let _ = fs::remove_file(obj);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// 结构体多维数组字段
#[test]
fn multidim_array_field_compiles() {
    let source = include_str!("../fixtures/c/multidim.c");
    let output = run_syntax_test("multidim-array-field", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// noreturn / _Noreturn: 函数末尾插入 ud2 防止落入后续代码
/// 覆盖 C11 _Noreturn、GCC __attribute__((noreturn/__noreturn__/_Noreturn))、
/// stdnoreturn.h 的 noreturn 宏、__declspec(noreturn) 等所有变体.
#[test]
fn noreturn_trap_emits_ud2_compiles() {
    let src = include_str!("../fixtures/c/noreturn_trap.c");
    let (out, asm) = run_asm_output_test("noreturn-trap", src);
    assert!(
        out.status.success(),
        "noreturn_trap compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // 按函数名检查: noreturn 函数必须在 ret 之前有 ud2.
    // 提取函数体: 从 `funcname:` 到下一个 `.size funcname, .-funcname`
    let noreturn_fns = [
        "c11_noreturn_exit",
        "gcc_noreturn_abort",
        "gcc_noreturn_alias",
        "std_noreturn_loop",
        "declspec_noreturn_handler",
    ];
    for fname in &noreturn_fns {
        let body = extract_function_body(&asm, fname);
        assert!(!body.is_empty(), "function {fname} not found in asm output");
        // 找 ret 位置, 确认前面有 ud2
        let ret_pos = body.find("\n\tret").expect("ret not found in noreturn fn");
        let pre = &body[..ret_pos];
        assert!(
            pre.contains("ud2"),
            "function {fname} is noreturn but missing ud2 before ret; body=\n{body}"
        );
    }
    // 控制对照: 普通函数 ret 前不应有 ud2
    let regular_body = extract_function_body(&asm, "regular_add");
    assert!(!regular_body.is_empty(), "regular_add not found in asm");
    let ret_pos = regular_body
        .find("\n\tret")
        .expect("ret not found in regular fn");
    let pre = &regular_body[..ret_pos];
    assert!(!pre.contains("ud2"), "regular_add should NOT have ud2 but does; pre=\n{pre}");
}

/// 语句表达式内 typeof 局部声明
#[test]
fn vfs_pressure_stmt_expr_compiles() {
    let source = include_str!("../fixtures/c/stmt_vfs.c");
    let output = run_syntax_test("vfs-pressure", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// 三元表达式指针分支可被解引用
#[test]
fn ternary_ptr_deref_compiles() {
    let source = include_str!("../fixtures/c/ternary_ptr.c");
    let output = run_syntax_test("ternary-ptr-deref", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// 三元表达式中 post-increment 副作用须正确;
/// 局部变量遮蔽全局时 gen_inc_dec 走栈路径而非 RIP-relative。
/// GCC torture 20000715-1.c
#[test]
#[cfg(unix)]
fn ternary_side_effects_local_shadows_global() {
    let src = include_str!("../fixtures/c/ternary_side_effects.c");
    let (out, _exe) = run_compile_and_run("ternary-side-effects", src);
    assert!(
        out.status.success(),
        "ternary_side_effects compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// 链式赋值类型截断: 赋值表达式的值是左值转换后的值 (C11 6.5.16p3),
/// 内层窄类型赋值的结果须按左值宽度/符号性重扩展后再传播给外层.
/// GCC torture 960801-1.c, 921218-2.c
#[test]
#[cfg(unix)]
fn chained_assignment_value_truncated_to_lvalue_type() {
    let src = include_str!("../fixtures/c/chained_assign_truncation.c");
    let (out, _exe) = run_compile_and_run("chained-assign-truncation", src);
    assert!(
        out.status.success(),
        "chained_assign_truncation failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// struct __attribute__((__may_alias__)) name
#[test]
fn may_alias_struct_compiles() {
    let source = include_str!("../fixtures/c/may_alias.c");
    let (output, _obj) = run_object_test("may-alias-struct", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// `__seg_fs` / `__seg_gs` (以及 `__seg_{cs,ds,es,ss}`) 地址空间限定符
///
/// 契约在第 26 轮翻了一次。旧断言是「asm 里不得出现 %fs:/%gs:」（当时只解析不
/// 处理）。那条契约与已经落地的实现互相矛盾：`emit/expr/lvalue.rs`、`dispatch.rs`、
/// `increment.rs` 早就按 pointee 的 `addr_space` 发前缀，但**只有 decl-specifier
/// 那一个位置**能把段带进类型系统 —— 于是同一个语义的几种拼写里只有一种生效
/// （实测 `int __seg_gs *p` 的解引用不生前缀，而 `__seg_gs int *f(void)` 会），
/// 那是比「全不发」更危险的 silently-wrong。
///
/// 现在两面都钉，并且**逐函数**钉（全局计数会被别人的前缀凑数）：
///   * 正向: 段限定 pointee 的每种访问形态都要发前缀（解引用 / 下标 / 成员 /
///     自增自减 / 局部变量 / 形参 / typedef / cast / typeof / 函数返回类型）;
///   * 反向: 不带段的 `test_plain` 与记为 Generic 的 cs/ds/es/ss 必须一个前缀也不发
///     （不写这一面，「逢访存就发前缀」也能把正向做绿）;
///   * 两个档位都跑：段信息必须在 SSA 往返里活下来（-O2 只发 `*p` 不发 `p[i]`
///     就是本轮抓到的）;
///   * 执行: 退出码 0 —— 用户态 GS base == 0，所以 gs 前缀不改变可观察行为；
///     fs 的那几个函数只定义不调用（理由见夹具头注释）。
///
/// 覆盖: 全局变量 / 函数返回类型 / 函数参数 / 局部变量 / cast / struct 字段 /
/// typedef / typeof / static 组合 / 多限定符链 / const 组合 / 全部 6 个 x86 段名 /
/// 函数指针声明符 / 函数指针字段声明符 / sizeof / Alignof。
#[test]
fn seg_qualifier_parses_all_positions_and_emits_segment_prefixes() {
    let source = include_str!("../fixtures/c/seg_qualifier.c");

    // (函数名, 期望前缀)：`Some("%gs:")` = 必须发 gs；`None` = 一个前缀也不许发。
    const GS_ACCESS: [&str; 11] = [
        "use_param_gs",   // 形参：基类型与 * 之间
        "local_test",     // 局部变量
        "cast_test",      // cast 出来的段指针
        "typedef_test",   // typedef 名 + cast
        "typeof_test",    // typeof 基类型
        "idx_gs",         // p[i] 读
        "store_gs",       // *p = v 写
        "idx_store_gs",   // p[i] = v 写
        "preinc_gs",      // ++*p 读—改—写
        "arrow_gs",       // *s->vp（字段是段指针）
        "use_ret_gs_ptr", // 经函数返回类型带段的指针解引用
    ];
    const FS_ACCESS: [&str; 1] = ["use_param_fs"];
    // 段限定符加在**对象本体**上（夹具）：段属于符号而不属于任何表达式的类型，
    // 所以这一族的真源是「符号→段」表（`emit_global_load/store` 两个下发口）与
    // 「先取址后访问」那一族的前缀真源。旧状态是**不发前缀且不报错**（silently-wrong）。
    const OBJ_GS_ACCESS: [&str; 8] = [
        "obj_read_gs",      // 标量读
        "obj_write_gs",     // 标量写
        "obj_incdec_gs",    // 自增后读回（读—改—写）
        "obj_idx_gs",       // 先取址、后访问：下标读
        "obj_idx_wr_gs",    // 下标写
        "obj_member_gs",    // 成员读（基址 + 字段偏移）
        "obj_member_wr_gs", // 成员写
        "obj_agg_copy_gs",  // 聚合拷贝（64 位下 `rep movsb` 的段前缀被 CPU 忽略）
    ];
    // fs 只定义不调用（用户态 FS base 是 TLS 地址，实测执行就是 SIGSEGV），断言在 asm 上。
    const OBJ_FS_ACCESS: [&str; 3] = ["obj_read_fs", "obj_write_fs", "obj_static_fs"];
    // 反向对照：不带段的全局、以及**取址（LEA）**——GAS 明说段重叠对 LEA 无效，
    // 在那里贴前缀只会做出「看着修了」的假象。
    const NO_SEGMENT: [&str; 8] = [
        "test_plain",
        "test_cs",
        "test_ds",
        "test_es",
        "test_ss",
        "obj_read_plain",
        "obj_addr_gs",
        "obj_addr_arr_gs",
    ];

    for flag in ["", "-O2"] {
        let (asm_out, asm_text) = run_asm_output_test_flags("seg-qualifier-asm", source, flag);
        assert!(
            asm_out.status.success(),
            "seg_qualifier [{flag}] 应能编译: {}",
            String::from_utf8_lossy(&asm_out.stderr)
        );
        for name in GS_ACCESS {
            let body = harness::seg_asm_body(&asm_text, name);
            assert!(!body.is_empty(), "[{flag}] 夹具里找不到函数 {name}（改名会让这些断言空判）");
            assert!(
                body.contains("%gs:"),
                "[{flag}] {name}: 段限定 pointee 的访问必须发 %gs:，实得\n{body}"
            );
        }
        for name in FS_ACCESS {
            let body = harness::seg_asm_body(&asm_text, name);
            assert!(!body.is_empty(), "[{flag}] 夹具里找不到函数 {name}（改名会让这些断言空判）");
            assert!(
                body.contains("%fs:"),
                "[{flag}] {name}: __seg_fs pointee 必须发 %fs:，实得\n{body}"
            );
        }
        for name in OBJ_GS_ACCESS {
            let body = harness::seg_asm_body(&asm_text, name);
            assert!(!body.is_empty(), "[{flag}] 夹具里找不到对象本体带段的函数 {name}");
            assert!(
                body.contains("%gs:"),
                "[{flag}] {name}: `__seg_gs` 加在对象本体上，每一笔访问必须发 %gs:，实得\n{body}"
            );
        }
        for name in OBJ_FS_ACCESS {
            let body = harness::seg_asm_body(&asm_text, name);
            assert!(!body.is_empty(), "[{flag}] 夹具里找不到对象本体带段的函数 {name}");
            assert!(
                body.contains("%fs:"),
                "[{flag}] {name}: `__seg_fs` 加在对象本体上必须发 %fs:，实得\n{body}"
            );
        }
        for name in NO_SEGMENT {
            let body = harness::seg_asm_body(&asm_text, name);
            assert!(!body.is_empty(), "[{flag}] 夹具里找不到反向对照函数 {name}");
            assert!(
                !harness::seg_has_prefix(&body),
                "[{flag}] {name}: 无限定 / Generic 段不得发前缀，实得\n{body}"
            );
        }
    }

    // 然后编译运行: gs 前缀在用户态不改可观察行为, 程序必须正常结束。
    let (output, exe) = run_compile_and_run("seg-qualifier", source);
    assert!(
        output.status.success(),
        "seg_qualifier compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    let _ = fs::remove_file(exe);
    assert_eq!(rc, 0, "seg_qualifier 夹具自检未通过（rc={rc}）");
}

/// 段寄存器限定符加在**对象本体**上（`__seg_gs int gv;` 这一形）。
///
/// 与上一条用例的分工：`seg_qualifier.c` 钉「限定符能出现在哪些语法位置」，而其中有
/// 几个位置 gcc 直接拒绝（`int * __seg_gs p`、形参带段等），所以那份夹具**不能**与 gcc
/// 对拍。本用例的夹具只放 gcc 完全接受的形状，钉的是另一件事：**段属于符号本体**，
/// 不挂在任何表达式的类型上 —— 所以发射点只能查「符号→段」表（`emit_global_load` /
/// `emit_global_store` 两个下发口，加「先取址后访问」那一族的前缀真源）。
///
/// 修前的状态是「不发前缀且不报错」（gcc 发 `mov %gs:0x0(%rip),%eax`），即静默访错段。
/// 三面都钉：
///   * 正向：标量/复合赋值/自增自减/下标（含 long、u8 窄形）/浮点与 long double/成员/
///     聚合拷贝/函数内 `static`/表达式里两个段全局 —— 逐函数要求前缀，且读—改—写那一族
///     要求**至少两笔**（只给写加前缀、读裸走是最容易被漏掉的错法）；
///   * 取址反向对照：`&gv` 必须**不发**前缀。GAS 明说 "segment override on `lea' is
///     ineffectual"，在那儿贴字节只会做出「看着修了」的假象；
///   * 轴分离：`__seg_gs int *pseg` 的**本体**写不发前缀（指针本身在默认段）而
///     `*pseg` 发（pointee 带段）；不带段的普通全局与局部遮蔽全局的同名变量一个前缀也
///     不发（不写这一面，「逢全局访存就发前缀」也能把正向做绿）。
///
/// 两个档位都跑：段信息必须在 SSA 往返里活下来。fs 侧只定义不调用（用户态 FS base 是
/// TLS 地址，实测执行就是 SIGSEGV），断言全部在 asm 上；最后与 gcc 四档做执行级对拍。
#[test]
fn seg_qualifier_on_object_body_emits_segment_prefixes() {
    let source = include_str!("../fixtures/c/seg_object_body.c");

    // (函数名, 最少前缀笔数)。计数而非只判存在：读—改—写形状只钉「有没有」的话，
    // 「只给写贴前缀、读裸走」这种半修状态能直接做绿。
    const GS: [(&str, usize); 24] = [
        ("obj_rd", 1),
        ("obj_wr", 1),
        ("obj_cad", 2),
        ("obj_csub", 2),
        ("obj_cmul", 2),
        ("obj_cand", 2),
        ("obj_cor", 2),
        ("obj_cxor", 2),
        ("obj_cmod", 2),
        ("obj_cshl", 2),
        ("obj_inc_post_stmt", 2),
        ("obj_inc_pre_val", 2),
        ("obj_dec_post_val", 2),
        ("arr_rd", 1),
        ("arr_wr", 1),
        ("arr_inc", 2),
        ("arr_rd_long", 1),
        ("arr_rd_u8", 1),
        ("dbl_rd", 1),
        ("ld_wr", 1),
        ("fld_cad", 2),
        ("agg_assign", 1),
        ("static_gs_inc", 2),
        ("two", 2),
    ];
    const FS: [&str; 5] = [
        "fs_rd",
        "fs_wr",
        "fs_static_rd",
        "fs_static_wr",
        "fs_arr_rd",
    ];
    const NO_PREFIX: [&str; 13] = [
        "obj_take", // &gv —— LEA 发前缀无效，必须不发
        "fld_take", // &gs —— 同上，目标是结构体
        "plain_take",
        "plain_rd",
        "plain_wr",
        "plain_cad",
        "plain_arr_rd",
        "plain_fld_wr",
        "plain_agg_copy",
        "static_plain_wr",
        "pseg_wr_obj",        // 带段指针的**本体**：默认段
        "p_plain_rd_pointee", // 普通指针的解引用
        "shadow_gs",          // 局部遮蔽同名段全局：走的是栈，不是段
    ];

    for flag in ["", "-O2"] {
        let (asm_out, asm_text) = run_asm_output_test_flags("seg-object-body-asm", source, flag);
        assert!(
            asm_out.status.success(),
            "seg_object_body [{flag}] 应能编译: {}",
            String::from_utf8_lossy(&asm_out.stderr)
        );
        for (name, min) in GS {
            let body = harness::seg_asm_body(&asm_text, name);
            assert!(!body.is_empty(), "[{flag}] 夹具里找不到函数 {name}（改名会让断言空判）");
            let got = body.matches("%gs:").count();
            assert!(
                got >= min,
                "[{flag}] {name}: 对象本体带 __seg_gs，至少 {min} 笔访问要发 %gs:，实发 {got} 笔，实得\n{body}"
            );
        }
        for name in FS {
            let body = harness::seg_asm_body(&asm_text, name);
            assert!(!body.is_empty(), "[{flag}] 夹具里找不到函数 {name}");
            assert!(
                body.contains("%fs:"),
                "[{flag}] {name}: 对象本体带 __seg_fs 必须发 %fs:，实得\n{body}"
            );
            assert!(
                !body.contains("%gs:"),
                "[{flag}] {name}: fs 侧的形状不得串到 gs 段，实得\n{body}"
            );
        }
        // 轴分离的另一面：pointee 带段的解引用仍要发前缀（不能因为改的是「符号表」
        // 那一轴就把 pointee 那一轴顶掉）。
        let pdp = harness::seg_asm_body(&asm_text, "pseg_rd_pointee");
        assert!(pdp.contains("%gs:"), "[{flag}] pseg_rd_pointee: {pdp}");
        for name in NO_PREFIX {
            let body = harness::seg_asm_body(&asm_text, name);
            assert!(!body.is_empty(), "[{flag}] 夹具里找不到反向对照函数 {name}");
            assert!(
                !harness::seg_has_prefix(&body),
                "[{flag}] {name}: 取址 / 不带段 / 指针本体都不得发前缀，实得\n{body}"
            );
        }
    }

    // 与 gcc 四档逐字对拍（本夹具全是 gcc 完全接受的形状）。
    harness::assert_all_levels_match_gcc(
        "c-seg-object-body",
        source,
        "段限定对象本体的访问在高档位下丢前缀或改错值",
    );
}

/// GCC 兼容：相同类型的重复 typedef 不报错
#[test]
fn compat_typedef_redefinition_compiles() {
    let source = include_str!("../fixtures/c/typedef.c");
    let (output, _obj) = run_object_test("compat-typedef", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// 局部变量可遮蔽全局函数名（index/basename 等 libc 符号）
#[test]
fn local_shadows_libc_function_name() {
    let source = include_str!("../fixtures/c/shadow.c");
    let (output, exe) = run_compile_and_run("shadow-libc-name", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(run_exe(&exe), 0);
}

/// _Complex 除法 codegen
#[test]
fn complex_div_run_returns_zero() {
    let source = include_str!("../fixtures/c/complex_div.c");
    let (output, exe) = run_compile_and_run("complex-div", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "complex_div should return 0, got {rc}");
}

#[test]
fn stdc_cx_limited_range_controls_complex_arithmetic_codegen() {
    let on_div = r#"
#pragma STDC CX_LIMITED_RANGE ON
double _Complex f(double _Complex a, double _Complex b) { return a / b; }
"#;
    let off_div = r#"
#pragma STDC CX_LIMITED_RANGE OFF
double _Complex f(double _Complex a, double _Complex b) { return a / b; }
"#;
    let on_mul = r#"
#pragma STDC CX_LIMITED_RANGE ON
double _Complex f(double _Complex a, double _Complex b) { return a * b; }
"#;
    let off_mul = r#"
#pragma STDC CX_LIMITED_RANGE OFF
double _Complex f(double _Complex a, double _Complex b) { return a * b; }
"#;
    let (on_out, on_obj) = run_object_test("stdc-cx-limited-div-on", on_div);
    assert!(
        on_out.status.success(),
        "CX_LIMITED_RANGE ON compile stderr: {}",
        String::from_utf8_lossy(&on_out.stderr)
    );
    let on_relocs = readelf_relocations(&on_obj);
    assert!(
        !on_relocs.contains("__divdc3"),
        "CX_LIMITED_RANGE ON should use inline limited formula: {on_relocs}"
    );
    let _ = fs::remove_file(&on_obj);

    let (off_out, off_obj) = run_object_test("stdc-cx-limited-div-off", off_div);
    assert!(
        off_out.status.success(),
        "CX_LIMITED_RANGE OFF compile stderr: {}",
        String::from_utf8_lossy(&off_out.stderr)
    );
    let off_relocs = readelf_relocations(&off_obj);
    assert!(
        off_relocs.contains("__divdc3"),
        "CX_LIMITED_RANGE OFF should use range-safe helper: {off_relocs}"
    );
    let _ = fs::remove_file(&off_obj);

    let (on_mul_out, on_mul_obj) = run_object_test("stdc-cx-limited-mul-on", on_mul);
    assert!(
        on_mul_out.status.success(),
        "CX_LIMITED_RANGE ON mul compile stderr: {}",
        String::from_utf8_lossy(&on_mul_out.stderr)
    );
    let on_mul_relocs = readelf_relocations(&on_mul_obj);
    assert!(
        !on_mul_relocs.contains("__muldc3"),
        "CX_LIMITED_RANGE ON should inline limited multiply: {on_mul_relocs}"
    );
    let _ = fs::remove_file(&on_mul_obj);

    let (off_mul_out, off_mul_obj) = run_object_test("stdc-cx-limited-mul-off", off_mul);
    assert!(
        off_mul_out.status.success(),
        "CX_LIMITED_RANGE OFF mul compile stderr: {}",
        String::from_utf8_lossy(&off_mul_out.stderr)
    );
    let off_mul_relocs = readelf_relocations(&off_mul_obj);
    assert!(
        off_mul_relocs.contains("__muldc3"),
        "CX_LIMITED_RANGE OFF should use range-safe multiply helper: {off_mul_relocs}"
    );
    let _ = fs::remove_file(&off_mul_obj);
}

/// double _Complex SysV AMD64 by-value argument and return ABI.
#[test]
fn double_complex_abi_run_returns_zero() {
    let source = include_str!("../fixtures/c/complex_abi.c");
    // 逐档跑：本夹具的两条历史缺陷都只在 -O2 起才暴露——字段式写入复数局部后
    // 读回（写被静默丢弃）与 `x + y` 的复数加法（重建时结果类型退化成 int）。
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        let (output, exe) = run_compile_and_run_flags("double-complex-abi", source, &[flag]);
        assert!(
            output.status.success(),
            "{flag} 编译失败: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "{flag}: double_complex_abi 应返回 0，实际 {rc}");
        let _ = fs::remove_file(exe);
    }
}

#[test]
fn function_return_keep_preserves_plain_ret() {
    let source = "int normal_return(int x) { return x + 1; }\n";
    let (output, obj_path) =
        run_object_test_flags("function-return-keep", source, &["-mfunction-return=keep"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    let obj_data = std::fs::read(&obj_path).expect("read object file");
    let text = elf64_section_data(&obj_data, ".text").expect("missing .text");
    assert!(text.contains(&0xC3), "keep mode should preserve plain ret bytes");
    let _ = std::fs::remove_file(&obj_path);
}

/// __int128 SysV 双寄存器传参与返回值
#[test]
fn int128_call_abi_run_returns_zero() {
    let source = include_str!("../fixtures/c/int128_abi.c");
    let (output, exe) = run_compile_and_run("int128-call-abi", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "int128_call_abi should return 0, got {rc}");
}

/// __int128 乘/除/取模运行时正确性
#[test]
fn int128_mul_div_mod_run_returns_zero() {
    let source = include_str!("../fixtures/c/int128_arith.c");
    let (output, exe) = run_compile_and_run("int128-mul-div-mod", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "int128_mul_div_mod should return 0, got {rc}");
}

/// `__int128` 聚合成员的初始化式必须真的落盘（store 曾整块静默丢失）
///
/// `emit_store` 对 size 不在 {1,2,4,8} 的值不发任何指令，struct/union 字段分支
/// 曾漏掉 `__int128` 那一臂 —— 成员只剩前面的零初始化。现场是内核
/// `arch/x86/include/asm/cmpxchg_64.h` 的
/// `union __u128_halves o = { .full = *(_oldp) }, n = { .full = (_new) };`：
/// `mm/slub.c` 的 `__slab_update_freelist` 里 `o`/`n` 全是 0，`lock cmpxchg16b`
/// 永远失败，boot 卡在失败返回路径的 `mfence` 上原地重试。
///
/// 四档逐挡与 gcc 对拍（错在 AST/SSA 共用的初始化发射上，每档都错）。
#[test]
fn int128_member_initializer_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "int128-member-init",
        include_str!("../fixtures/c/int128_member_init.c"),
        "`__int128` 成员/元素初始化式整块丢失或高半补齐错（失败码：1=union 指定初始化器、\
         2=struct 成员、3=位置初始化器、4=常量、5=零扩展、6=符号扩展、7=数组、\
         8=内核 try_cmpxchg 循环不收敛）",
    );
}

/// 数组成员表达式（`static_calls_table.capable`，类型
/// `struct lsm_static_call[2]`）作指针字段的静态初始化式时，必须按 C11
/// 6.3.2.1p3 退化成「符号 + 字段偏移」的地址常量：缺这一臂则既不发
/// 重定位（指针恒 NULL），兜底又按数组长度填零，把元素 stride 撑大。
/// 内核现场：`capability_hooks[]` 的 stride 从 24 变 64，
/// `security_add_hooks` 读到 `hl->scalls == NULL`，boot 空指针崩。
#[test]
fn global_member_array_address_initializer_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "global-member-array-addr-init",
        include_str!("../fixtures/c/global_member_array_addr_init.c"),
        "数组成员地址作静态初始化式未折成符号重定位、或元素 stride 被成员数组长度撑大\
         （失败码：1=首个 .scalls、2=第二个 .scalls 偏移、3=hook 指针、\
         4=stride、5=数组总大小、6=extern 全局成员偏移、7=&member[i] 回归）",
    );
}

/// 数组元素是复合字面量 `(T){…}` 时，它已经是整个元素的初始化器，
/// 不能再被 brace elision 当成扁平标量分组（内核 `static_calls_table` 形状）。
#[test]
fn compound_literal_array_element_init_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "compound-lit-array-elem-init",
        include_str!("../fixtures/c/compound_literal_array_element_init.c"),
        "复合字面量元素被 brace elision 拆分合并，元素 stride/字段位移错位\
         （失败码：1/2=静态 capable[0/1]、3/4=静态 settime[0/1]、5=stride/sizeof、\
         6/7=局部数组 arr[0/1]、8=扁平标量分组回归、9=二维 char 行回归）",
    );
}

/// 结构体成员 / 数组元素被 **8 字节聚合语句表达式**初始化时，交付轴
/// （`rvalue_is_buffer_addr`）成立 —— rax 里是物化槽地址，不是值。成员初始化
/// 路径旧的「size > 8 或 CompoundLit」两条都不命中，把槽地址当成成员值存下。
/// 内核现场：`mm/mempolicy.c` 的 `preferred_node_policy[nid].v.nodes =
/// nodemask_of_node(nid)`，`first_node()` 从栈地址里取出位号 3，
/// `node_data[3]` 为 NULL，`prepare_alloc_pages` 在 0x1508 上 #PF → #DF。
#[test]
fn stmt_expr_aggregate_member_init_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "stmt-expr-agg-member-init",
        include_str!("../fixtures/c/stmt_expr_aggregate_member_init.c"),
        "8 字节聚合语句表达式的交付地址被当成员值存储\
         （失败码：1/2=静态数组元素 .v.nodes、4=直接成员赋值、8=局部数组元素、\
         16=花括号成员回归、32=寄存器交付 Call 回归、64=>8B 语句表达式回归、\
         128=Ident 拷贝回归、256=标量成员回归）",
    );
}

/// `for` 初始化子句里的声明带 `__attribute__((cleanup))` 时，
/// 析构的作用域是**整个 for 语句**（跨迭代存活），不是 parser 合成的那个块。
/// 内核 `__scoped_guard` 就是这条形状：一旦析构提前，锁在循环体之前就被放掉，
/// `try_to_wake_up` 的 p->pi_lock 在 IRQ 打开时被丢弃 ⇒ sched_tick 自旋 rq 锁活锁。
#[test]
fn scoped_guard_cleanup_scope_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "scoped-guard-cleanup-scope",
        include_str!("../fixtures/c/scoped_guard_cleanup_scope.c"),
        "for-init 声明的 cleanup 被就地收尾，guard 体跑在锁外\
         （失败码：1=体内未持有、2=嵌套、4=break、8=continue、16=return、\
         32=出语句仍持锁、64=内层 for 误析构、128=重复构造）",
    );
}

/// 嵌套 `scoped_guard` 的两个守卫都叫 `scope`，但块内声明有
/// rename_shadow_var、for-init 声明没有 ⇒ 共用一个帧槽。内核现场：
/// `sched_mm_cid_exit/fork` 的 `mm_cid.mutex` 永不释放，
/// `pthread_create`/线程退出全部阻塞（4 核 idle，永久挂死）。
#[test]
fn nested_guard_same_name_slots_distinct_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "nested-guard-slots-distinct",
        include_str!("../fixtures/c/nested_guard_slots_distinct.c"),
        "嵌套 for-init 同名 cleanup 守卫共用一帧槽，外层析构释放了内层对象\
         （失败码：1=两层嵌套、2=三层嵌套、4=遮蔽块内同名变量、8=同一对象计数）",
    );
}

/// `__attribute__((aligned(<常量表达式>)))` 的 mini-parser 必须
/// 按常量求值到底：枚举常量是操作数，`1 << WORK_STRUCT_PWQ_SHIFT` 不能
/// 被折成 `1`（那会把 256 对齐静默降成自然对齐）。内核现场：
/// `struct pool_workqueue {...} __aligned(1 << WORK_STRUCT_PWQ_SHIFT)`
/// → KMEM_CACHE 的 `.align` 从 256 变 8 → `init_pwq` 的 BUG_ON。
///
/// 四档逐档与 gcc 对拍（对齐在 AST 阶段就定了，每档都错）。
#[test]
fn aligned_enum_expr_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "aligned-enum-expr",
        include_str!("../fixtures/c/aligned_enum_expr.c"),
        "`aligned(表达式)` 里的枚举常量未被求值、或未知操作数被静默折损\
         （失败码：1=__alignof__ 枚举左移、2=sizeof 取整、3=指定初始化器、\
         4=静态对象实际地址对齐、5=__aligned(枚举常量)、6=枚举加法、\
         7=1<<8 字面量、8=乘法、9=文件作用域折叠、10=init_pwq 形状）",
    );
}

/// 8 字节聚合变量的初始化必须按「交付轴」判整块拷贝。
/// 内核 `guard(mutex)` 的 `class_mutex_t`（`struct { struct mutex *lock; }`，
/// 8 字节）由 `__always_inline` 构造器返回；内联后初始化式是 StmtExpr，
/// rax 里交付的是物化槽地址。旧判据「size > 8 或 CompoundLit」把它当标量，
/// 变量槽被写成栈地址，destructor 对栈解锁 ⇒ 真实 mutex 永不解锁 ⇒
/// 第二次加锁自旋自死锁（boot 停在 `RCU Tasks: Setting shift to 0 …`）。
///
/// 四档逐档与 gcc 对拍；三个声明站点（函数顶层/块/语句表达式）全覆盖。
#[test]
fn agg_init_guard_mutex_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "agg-init-guard-mutex",
        include_str!("../fixtures/c/agg_init_guard_mutex.c"),
        "8 字节聚合初始化把物化槽地址当值存进变量（失败码：1=cleanup 变量槽不是\
         lock 指针、2=真实 mutex 未解锁、3=计数器错、4=函数顶层 8B struct、\
         5=顶层 4B struct、6=块内声明、7=语句表达式块内声明、\
         8-11=Ident 拷贝/Deref 目标等回归护栏）",
    );
}

/// 链式设计符指向位域（`.bits.p = 1`）必须按 `bit_offset` 打包。
/// 全局静态初始化（`elf/init_list.rs`）与运行时初始化（`gen_init_list`）原来
/// 都只对单层 `.field` 取位域信息，链式设计符落进普通标量写：值被放在字段
/// 起始字节、丢掉单元内移位。内核 `arch/x86/kernel/idt.c` 的 `def_idts[]`
/// 正是这个形状 —— IDT 门的 `p` 位为 0，第一个 `ud2`（`WARN_ON_ONCE`）
/// 直接 #GP(0x0032) → #DF → triple fault（boot 停在 `NR_IRQS: 4352…`）。
#[test]
fn designator_chain_bitfield_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "designator-chain-bitfield",
        include_str!("../fixtures/c/designator_chain_bitfield.c"),
        "链式设计符指向位域时未按 bit_offset 打包\
         （失败码：1-4=全局 packed 位域链 .p/.type/.ist、5=运行时局部、\
         6=静态局部、7=非 packed 容器 bit8/bit15、8=普通嵌套字段回归、\
         9=经 union 成员、10=数组元素后链式位域）",
    );
}

/// 局部结构体/联合体初始化器必须**整块清零**，与尺寸无关。
/// 旧写法只在 `struct_size <= 128` 时逐字节清，内核 `struct vma_merge_struct`
/// （0x90B）的 `VMG_MMAP_STATE` 因此把栈残值留在 `.target`，`vma_expand()`
/// 把 1 当 `vm_area_struct *` 解引用（#PF at 0x29）。
#[test]
fn big_struct_designator_zero_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "big-struct-designator-zero",
        include_str!("../fixtures/c/big_struct_designator_zero.c"),
        "初始化器未列出的成员必须置零（失败码：1=144B 结构、2=136B 结构、\
         3=128B 边界、4=160B union、5=嵌套大结构）",
    );
}

/// float/double 取模软件实装 (divss/divsd + trunc)
#[test]
fn float_mod_run_returns_zero() {
    let source = include_str!("../fixtures/c/float_mod.c");
    let (output, _exe) = run_compile_and_run("float-mod", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    #[cfg(unix)]
    {
        let rc = run_exe(&_exe);
        assert_eq!(rc, 0, "float_mod should return 0, got {rc}");
    }
}

/// 回归: `__builtin_isinf` 对 ±Inf 恒 1, `isinf_sign` 返回 ±1 (float/double/
/// long double/_Float16/_Float32x/_Float64x/_Float128 全宽度)。
/// 夹具逐个检查并打印失败码，覆盖 abs 掩码、movmskps 符号位、f64x 常量通道
/// 与普通 isinf 的归一化四类缺陷。
#[test]
fn builtin_isinf_sign_all_widths_matches_gcc() {
    let source = include_str!("../fixtures/c/builtin_isinf_sign.c");
    let (output, _exe) = run_compile_and_run("builtin-isinf-sign", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    #[cfg(unix)]
    {
        let rc = run_exe(&_exe);
        assert_eq!(rc, 0, "builtin_isinf_sign 语义错 (失败码见 stdout), got {rc}");
    }
}

/// __int128 &&/|| 高 64 位合并后再 test
#[test]
fn int128_logical_run_returns_zero() {
    let source = include_str!("../fixtures/c/int128_log.c");
    let (output, _exe) = run_compile_and_run("int128-logical", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    #[cfg(unix)]
    {
        let rc = run_exe(&_exe);
        assert_eq!(rc, 0, "int128_logical should return 0, got {rc}");
    }
}

/// 全局数组 [rip+disp32+idx*scale] 单指令加载
#[test]
fn global_indexed_run_returns_zero() {
    let source = include_str!("../fixtures/c/global_idx.c");
    let (output, _exe) = run_compile_and_run("global-indexed", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    #[cfg(unix)]
    {
        let rc = run_exe(&_exe);
        assert_eq!(rc, 0, "global_indexed should return 0, got {rc}");
    }
}

/// 参数/局部遮蔽同名全局: 聚合赋值、向量元素、__int128 读写都
/// 必须选局部槽而不是全局符号。
/// GCC torture ipa/20040703-wpa.c 的 `cpp_num num` 参数与全局 num 同名,
/// -O2 下 `orig = num` 曾被绑到全局符号 (res.low 错值 abort)。
#[test]
#[cfg(unix)]
fn global_local_shadow_uses_local_slot() {
    let source = include_str!("../fixtures/c/global_local_shadow_agg.c");
    for flags in [&[][..], &["-O1"][..], &["-O2"][..]] {
        let (out, exe) = run_compile_and_run_flags("global-local-shadow", source, flags);
        assert!(
            out.status.success(),
            "global_local_shadow {flags:?} compile failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "global_local_shadow {flags:?} should return 0, got {rc}");
    }
}

/// 64 字节 __int128 元素向量与标量混合运算: 标量广播必须逐 lane 复用
/// 同一槽, 全局 128 位向量元素读写必须搬完整 16 字节 (pr116037 / pr119318)。
#[test]
#[cfg(unix)]
fn int128_vector_scalar_broadcast_runs() {
    let source = include_str!("../fixtures/c/int128_vector_broadcast.c");
    for flags in [&[][..], &["-O1"][..], &["-O2"][..]] {
        let (out, exe) = run_compile_and_run_flags("int128-vector-broadcast", source, flags);
        assert!(
            out.status.success(),
            "int128_vector_broadcast {flags:?} compile failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "int128_vector_broadcast {flags:?} should return 0, got {rc}");
    }
}

/// __builtin_add/sub_overflow_p: 目标类型窄于 128 位操作数时, 必须按
/// 操作数完整宽度运算再判截断 (pr117476-2: ~g 全 1 放不进 unsigned long)。
#[test]
#[cfg(unix)]
fn overflow_p_wide_operand_runs() {
    let source = include_str!("../fixtures/c/overflow_p_wide.c");
    for flags in [&[][..], &["-O2"][..]] {
        let (out, exe) = run_compile_and_run_flags("overflow-p-wide", source, flags);
        assert!(
            out.status.success(),
            "overflow_p_wide {flags:?} compile failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "overflow_p_wide {flags:?} should return 0, got {rc}");
    }
}

/// 3/5 字节结构体变参交付 + 空结构体返回（GCC torture 931004-12 /
/// strct-stdarg-1 / compile/920928-5）。
///
/// 标量 store 的编码宽度集只有 {1,2,4,8}，3/5 字节聚合因此归入整块拷贝；
/// `va_arg_result_in_memory` 必须与 `value_is_whole_copy` 同源，否则赋值
/// 路由会按类型轴走通用物化，把 8 字节寄存器值存进目标下方 8 字节的临时
/// 区，覆盖紧邻的循环变量（实测 i 变成 0x1E140A，循环只跑一趟）。空聚合
/// （size 0）反过来不得进整块拷贝，否则函数指针参数返回时去要物化缓冲地址
/// 而 panic。
#[test]
#[cfg(unix)]
fn small_struct_va_arg_and_empty_return_run() {
    let source = include_str!("../fixtures/c/small_struct_va_arg.c");
    for flags in [&[][..], &["-O1"][..], &["-O2"][..]] {
        let (out, exe) = run_compile_and_run_flags("small-struct-va-arg", source, flags);
        assert!(
            out.status.success(),
            "small_struct_va_arg {flags:?} compile failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rc = run_exe(&exe);
        assert_eq!(
            rc, 0,
            "small_struct_va_arg {flags:?} should return 0, got {rc} \
             (1/2/3=3-byte va_arg, 4/5=5-byte va_arg, 6=empty struct return)"
        );
    }
}

/// __builtin_bswap128 (GCC 14): 运行期与 parser 常量折叠两条路径。
#[test]
#[cfg(unix)]
fn bswap128_builtin_runs() {
    let source = include_str!("../fixtures/c/bswap128.c");
    for flags in [&[][..], &["-O2"][..]] {
        let (out, exe) = run_compile_and_run_flags("bswap128", source, flags);
        assert!(
            out.status.success(),
            "bswap128 {flags:?} compile failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "bswap128 {flags:?} should return 0, got {rc}");
    }
}

/// 枚举最后一个成员取 LONG_LONG_MAX 是合法用例 (GCC torture
/// tree-ssa/builtin-sprintf-warn-19.c: `llmax = __LONG_LONG_MAX__`):
/// 隐式递增游标 i64::MAX + 1 曾在解析期溢出 panic。
#[test]
fn enum_max_last_member_compiles() {
    let output = run_syntax_test(
        "enum-max-last",
        "typedef enum { i0, imax = __INT_MAX__ } Int;\n\
         typedef enum { ll0, llmax = __LONG_LONG_MAX__ } LLong;\n\
         int main(void) { return (int) (llmax == __LONG_LONG_MAX__) - 1; }\n",
    );
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// LONG_LONG_MAX 之后还有隐式成员: 与 GCC 同口径诊断溢出 (不得 panic)。
#[test]
fn enum_implicit_after_max_diagnoses_overflow() {
    let output = run_syntax_test(
        "enum-overflow",
        "enum { ya = __LONG_LONG_MAX__, yb };\nint main(void) { return 0; }\n",
    );
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("overflow in enumeration values"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// C 前端补洞: 新增特性

/// MS 扩展关键字: _ms_restrict / __declspec / __pragma
#[test]
#[cfg(unix)]
fn ms_extensions_compile_and_run() {
    let source = include_str!("../fixtures/c/ms_ext.c");
    let (output, exe) = run_compile_and_run("ms-extensions", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "ms_extensions should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// 链式 designated initializer (ISO C99 6.7.8/19: `.a.b.c` 或 `[0].field`).
/// 用于 Linux kernel `_ddebug.key.dd_key_true = ...` 初始化 union 成员.
#[test]
fn chained_designator_init() {
    let src = r#"
struct inner1 { int a; int b; };
struct inner2 { int x; struct inner1 sub; };
struct outer {
    int tag;
    union {
        struct inner1 k1;
        struct inner2 k2;
    } u;
};
int main(void) {
    struct outer s1 = { .tag = 7, .u.k2.x = 11, .u.k2.sub.a = 22, .u.k2.sub.b = 33 };
    if (s1.tag != 7) return 1;
    if (s1.u.k2.x != 11) return 2;
    if (s1.u.k2.sub.a != 22) return 3;
    if (s1.u.k2.sub.b != 33) return 4;
    // 数组中的链式 designator
    struct inner1 arr[3] = { [0].a = 100, [1].b = 200, [2].a = 300 };
    if (arr[0].a != 100 || arr[0].b != 0) return 5;
    if (arr[1].a != 0 || arr[1].b != 200) return 6;
    if (arr[2].a != 300 || arr[2].b != 0) return 7;
    return 0;
}
"#;
    let mut child = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-x", "c", "-o", "/tmp/chained.o", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn dcc");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(src.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "chained designator compile failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_file("/tmp/chained.o");
}

/// -ftrapv: 有符号取负溢出 (e.g. -INT_MIN) 应调用 __dcc_trapv_overflow.
#[test]
#[cfg(unix)]
fn trapv_negation_overflow() {
    // 用函数参数避免编译期常量折叠: x 在运行期为 INT_MIN
    let source = "extern void exit(int);\n\
void __dcc_trapv_overflow(void) {\n\
    exit(99);\n\
}\n\
int negate(int x) { return -x; }\n\
int get_int_min(void) { return -2147483647 - 1; }\n\
int main(void) { return negate(get_int_min()); }\n";
    let (_, run, log, exe_path) = run_sanitized_binary("trapv-neg", source, &["-ftrapv"]);
    assert_exit_code(&run, 99, &log);
    let _ = fs::remove_file(&exe_path);
}

#[test]
#[cfg(unix)]
fn thread_local_exec_returns_15() {
    let src = include_str!("../fixtures/c/tls_simple.c");
    let (out, exe) = run_compile_and_run("tls", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(run_exe(&exe), 15, "tls counter");
    let _ = fs::remove_file(&exe);
}

#[test]
#[cfg(unix)]
fn kr_old_style_function() {
    let src = include_str!("../fixtures/c/kr_func.c");
    let (out, exe) = run_compile_and_run("kr", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(run_exe(&exe), 7);
    let _ = fs::remove_file(&exe);
}

#[test]
fn implicit_function_decl_is_error_by_default() {
    // C23 严格模式下隐式函数声明是错误
    let src = "int main(void) { return missing_func(1); }\n";
    let path = std::env::temp_dir().join(format!("dcc-implicit-func-{}.c", std::process::id()));
    fs::write(&path, src).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c23", "-fsyntax-only"])
        .arg(&path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "implicit function should fail");
    assert!(stderr.contains("E0017"), "expected E0017: {stderr}");
    assert!(
        stderr.contains("implicit declaration of function ‘missing_func’"),
        "expected function name in diagnostic: {stderr}"
    );
}

#[test]
fn implicit_function_decl_wno_disables_the_diagnostic() {
    // gcc 14.2.0 实测（GCC 14 起这一族在 C99+ 默认按 error 交，`-Wno-` 是**关闭**手段）：
    // `-std=gnu11`/`-std=c11`/`-std=gnu23`/`-std=c23` 四档加
    // `-Wno-implicit-function-declaration` 都零诊断、`rc=0` 落产物。
    // 旧断言「严格档下 `-Wno-` 仍报错」是旗只解析、发射点没消费的假象。
    let src = "int main(void) { return missing_func(1); }\n";
    let path = std::env::temp_dir().join(format!("dcc-wno-func-{}.c", std::process::id()));
    fs::write(&path, src).unwrap();
    for std in ["-std=c23", "-std=gnu23", "-std=c11"] {
        let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([std, "-Wno-implicit-function-declaration", "-fsyntax-only"])
            .arg(&path)
            .output()
            .expect("run dcc");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "{std} + -Wno-implicit-function-declaration 要能过（gcc 14 四档同判）: {stderr}"
        );
        assert!(
            !stderr.contains("E0017") && !stderr.contains("W1000"),
            "{std}: 关掉之后不许留这一句: {stderr}"
        );
    }
    let _ = fs::remove_file(&path);
}

#[test]
fn implicit_int_error_by_default_and_wno_disables_it() {
    // 同一族另一枚（`D721`/`E1152`）：gcc 14.2.0 在 gnu11/c11/gnu23/c23 四档默认都是
    // `error: return type defaults to ‘int’ [-Wimplicit-int]`、`rc=1`，
    // 加 `-Wno-implicit-int` 后零诊断、`rc=0`；gnu89 本来就静默。
    let src = "static x;\n";
    let path = std::env::temp_dir().join(format!("dcc-implicit-int-{}.c", std::process::id()));
    fs::write(&path, src).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(args)
            .arg(&path)
            .output()
            .expect("run dcc")
    };
    for std in ["-std=c23", "-std=gnu11"] {
        let output = run(&[std, "-fsyntax-only"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{std}: 默认档位是 error（GCC 14+ 口径）: {stderr}");
        assert!(stderr.contains("E1152"), "{std}: expected E1152: {stderr}");

        let output = run(&[std, "-Wno-implicit-int", "-fsyntax-only"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "{std} + -Wno-implicit-int 要能过（gcc 14 四档同判）: {stderr}"
        );
        assert!(
            !stderr.contains("E1152") && !stderr.contains("W0001"),
            "{std}: 关掉之后不许留这一句: {stderr}"
        );
    }
    let _ = fs::remove_file(&path);
}

#[test]
fn gnu89_implicit_function_decl_warns_and_continues() {
    let src = "int main(void) { return missing_func(1); }\n";
    let path = std::env::temp_dir().join(format!("dcc-gnu89-func-{}.c", std::process::id()));
    fs::write(&path, src).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=gnu89", "-fsyntax-only"])
        .arg(&path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "gnu89 implicit function should not error: {stderr}");
    // 复钉（2026-11-07，机读两侧同量）：宿主在 `-std=gnu89` 下对隐式声明**零句** ⇒ 本站同读，不许再期望 W1000。
    assert!(!stderr.contains("implicit declaration"), "gnu89 不许问隐式声明: {stderr}");
}

/// strict-aliasing 开关应被接受且保持静默；行为差异由 SSA pass 的单测覆盖。
#[test]
fn strict_aliasing_flags_are_silent() {
    let src = "int main(void) { return 0; }\n";
    let path = std::env::temp_dir().join(format!("dcc-strict-alias-{}.c", std::process::id()));
    fs::write(&path, src).unwrap();
    let run = |flag: &str| {
        // 用 `-S -o <临时文件>` 走完整编译流程并检查 stderr。
        // 输出路径也不能是 `/dev/null`：编译器写产物是先 unlink 再新建，那会把设备节点
        // 按 umask 重建（参 harness::discard_out）。
        let asm_out = discard_out("strict-alias");
        let mut extra: Vec<&str> = Vec::new();
        if !flag.is_empty() {
            extra.push(flag);
        }
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-S", "-o"])
            .arg(&asm_out)
            .args(&extra)
            .arg(&path)
            .output()
            .expect("run dcc");
        let _ = fs::remove_file(&asm_out);
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    };

    let (ok, err) = run("-fstrict-aliasing");
    assert!(ok, "-fstrict-aliasing 应编译成功: {err}");
    assert!(
        !err.contains("strict-aliasing"),
        "-fstrict-aliasing 已实现局部语义，不得警告: {err}"
    );

    let (ok, err) = run("-fno-strict-aliasing");
    assert!(ok, "-fno-strict-aliasing 应编译成功: {err}");
    assert!(!err.contains("strict-aliasing"), "-fno-strict-aliasing 应静默接受: {err}");

    let (ok, err) = run("");
    let _ = fs::remove_file(&path);
    assert!(ok, "默认应编译成功: {err}");
    assert!(!err.contains("strict-aliasing"), "不传标志时不得警告: {err}");
}

// const_eval / 严格类型检查 / 运行时检查

/// 浮点常量求值
#[test]
#[cfg(unix)]
fn m15_float_const_eval() {
    let src = include_str!("../fixtures/c/float_const.c");
    let (out, exe) = run_compile_and_run("m15-float-const", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0);
    let _ = fs::remove_file(&exe);
}

/// 字符串字面量求值 + 拼接
#[test]
#[cfg(unix)]
fn m15_string_literal_and_concat() {
    let src = include_str!("../fixtures/c/string_const.c");
    let (out, exe) = run_compile_and_run("m15-string-concat", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0);
    let _ = fs::remove_file(&exe);
}

/// 地址常量求值
#[test]
#[cfg(unix)]
fn m15_address_const() {
    let src = include_str!("../fixtures/c/address_const.c");
    let (out, exe) = run_compile_and_run("m15-addr-const", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0);
    let _ = fs::remove_file(&exe);
}

/// const_eval 增强: 位域宽度常量表达式 + sizeof/alignof + 三元 + 类型转换 + 枚举
#[test]
#[cfg(unix)]
fn const_eval_comprehensive_bitfield_sizeof_ternary() {
    let src = include_str!("../fixtures/c/const_eval_comprehensive.c");
    let (out, exe) = run_compile_and_run("const-eval-comprehensive", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "runtime exit code should be 0");
    let _ = fs::remove_file(&exe);
}

/// Struct ABI 综合测试: 8B SSE / 16B SSE / 16B Integer / 24B Memory
/// 类结构体传值与返回值, 验证 SysV AMD64 ABI 各分类正确性.
#[test]
#[cfg(unix)]
fn struct_abi_comprehensive() {
    let src = include_str!("../fixtures/c/struct_abi_comprehensive.c");
    let (out, exe) = run_compile_and_run("struct-abi-comprehensive", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0);
    let _ = fs::remove_file(&exe);
}

/// Struct/Union ABI 扩展测试: 对齐填充、混合 float/int、SIMD 向量、
/// 联合、嵌套结构体、位域等复杂场景, 验证完整 SysV ABI 分类算法.
#[test]
#[cfg(unix)]
fn struct_abi_extended() {
    let src = include_str!("../fixtures/c/struct_abi_extended.c");
    let (out, exe) = run_compile_and_run("struct-abi-extended", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0);
    let _ = fs::remove_file(&exe);
}

/// 小尺寸 struct (<= 8B) 在块内用复合字面量初始化:
/// 复合字面量的值通道是**缓冲地址**, 必须整块拷贝进变量槽 —— 不能把
/// `size > 8` 当成聚合拷贝的唯一判据 (内核 `pgprot_t`/APIC fixmap 踩过:
/// 地址被当 pte 值, 启动 #PF -> #GP -> #DF). 覆盖块内声明与语句表达式两条路径.
#[test]
#[cfg(unix)]
fn struct_small_compound_init_in_block() {
    let src = include_str!("../fixtures/c/struct_small_compound_init.c");
    let (out, exe) = run_compile_and_run("struct-small-compound-init", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "small struct compound-literal init stored an address");
    let _ = fs::remove_file(&exe);
}

/// a6 本体：80-bit `long double` 的对象表示 + 算术 + 比较。
/// 夹具自己要求双层判据：stdout 的 `%Lf` 文本与 gcc 逐字符一致（防“退出码对了
/// 但数字不同”的部分实现），退出码独立表达失败（拿 gcc 实测的 80-bit 位型做
/// memcmp，而不是拿只有 f64 精度的十进制字面量当右操作数——那会假红）。
/// 与 `ld80_arith_cmp.c` 不重叠：那件只跑关系比较的 bit0..bit3，本件跑对象位型
/// 与 `volatile` 除法（避开前端常量折叠那条假绿路径）。
/// 原先由一次性脚本 `scripts/tmp_ld80.sh` 驱动；该脚本已删，本用例是唯一入口。
#[test]
#[cfg(unix)]
fn ld80_arith_object_bits_and_ops_match_gcc() {
    let src = include_str!("../fixtures/c/ld80_arith.c");
    let rc = run_gcc_cross_check("ld80-arith-a6", src);
    assert_eq!(rc, 0, "ld80_arith: 80-bit 位型/算术/比较判据未全中（期望退出码 0）");
}

/// 80-bit `long double` 算术与比较回归。夹具里 bit0/1/2 三项判据**只有真
/// x87 80-bit 运算才成立**（f64 下 `1/3` 与拓宽后的 f64 基准相等、`1+2^-63`
/// 舍回 1、累加结果不同），且已单独验证过它们的鉴别力（把结果先过
/// 一遍 `double` 再比，对应位会变 0）。stdout 逐字符比较则防住
/// “退出码对了但数字不同”那种部分实现。
#[test]
#[cfg(unix)]
fn ld80_arith_cmp() {
    let src = include_str!("../fixtures/c/ld80_arith_cmp.c");
    let (out, exe) = run_compile_and_run("ld80-arith-cmp", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "80-bit 算术/比较判据未全中 (期望 r=15)");
    let _ = fs::remove_file(&exe);
}

/// float 后缀的十六进制浮点字面量必须正确解析：旧实现 Type::Float
/// 分支直接调 Rust 的 f32::from_str，它不接受 `0x...p...` 形式，
/// 解析失败静默回落 0.0（gcc.dg/torture/fp-double-convert-float-1.c
/// 的期望值字面量因此被当成 0）。夹具用整数位型逐字比对。
#[test]
#[cfg(unix)]
fn hex_float_f32_literal() {
    let src = include_str!("../fixtures/c/hex_float_f32_literal.c");
    let (out, exe) = run_compile_and_run("hex-float-f32-literal", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "float 十六进制浮点字面量位型不符");
    let _ = fs::remove_file(&exe);
}

/// uint64 → double 转换必须单次舍入并保留 sticky 位：旧实现 bit63=1
/// 路径只做 `x >> 1` 丢掉被移出的 bit0，再乘 2；非默认舍入模式下方向
/// 错误（2^63+1 在 FE_UPWARD 下应舍到 2^63+2048）。夹具跑四个舍入
/// 方向 + bit63=0 正数路径健全性。
#[test]
#[cfg(unix)]
fn uint64_to_double_respects_rounding_mode() {
    let src = include_str!("../fixtures/c/uint64_to_double_rounding.c");
    let (out, exe) = run_compile_and_run("uint64-to-double-rounding", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "uint64->double 转换在非默认舍入模式下方向错误");
    let _ = fs::remove_file(&exe);
}

/// float/double → long double 的赋值转换只压一次 x87 栈：旧缺陷在
/// `emit_float_precision_convert` 拓宽进 st(0) 之后，store 前又按旧 r_ty
/// 从陈旧 xmm0 重复压栈一次，`fstpt` 只弹一次 ⇒ 每次赋值泄露 1 项，
/// 8 次后 `fld` 触发 #IS 置 FE_INVALID（builtin-iseqsig-3 因此 abort）。
/// 夹具同时覆盖局部 volatile 与全局两条 Ident 赋值路径。
#[test]
#[cfg(unix)]
fn ld80_assign_from_float_no_x87_leak() {
    let src = include_str!("../fixtures/c/ld80_assign_from_float_no_x87_leak.c");
    let (out, exe) = run_compile_and_run("ld80-assign-from-float-no-leak", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "float->long double 赋值泄漏 x87 栈项或污染 FE_INVALID");
    let _ = fs::remove_file(&exe);
}

/// __builtin_roundeven 的常量实参必须在编译期折叠（C23 ties-to-even
/// 取整）：夹具刻意不依赖 libm（dcc 自行链接不带 -lm），只要任何一处
/// 没折成字面量就会 undefined reference to `roundeven'。同时校验
/// 半值到偶 / NaN / Inf / -0.0 符号保留的语义。
#[test]
#[cfg(unix)]
fn roundeven_constants_fold() {
    let src = include_str!("../fixtures/c/roundeven_const_fold.c");
    let (out, exe) = run_compile_and_run("roundeven-const-fold", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "roundeven 常量折叠语义错误或仍有 libm 引用");
    let _ = fs::remove_file(&exe);
}

/// __builtin_roundevenf128 的常量折叠：实参拼接（`0x1p64f128 + 0.5f128`）
/// 要走 binary128 的 128 位整数尾数加法/比较，外层 roundeven 在 113 位
/// 尾数上取整；0x1p64+0.501 经 f64/80 位中转会丢到 0.5 附近而折错。夹具
/// 同时用 __builtin_constant_p 锁住「已折叠」。
#[test]
#[cfg(unix)]
fn roundevenf128_constants_fold() {
    let src = include_str!("../fixtures/c/roundevenf128_const_fold.c");
    let (out, exe) = run_compile_and_run("roundevenf128-const-fold", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "roundevenf128 常量折叠语义错误或未折叠");
    let _ = fs::remove_file(&exe);
}

/// 取整族内建的常量折叠：trunc/floor/ceil/round/lround/llround 与 GCC
/// 扩展的 lfloor/llfloor/lceil/llceil 必须对 double/float/long double
/// 三种后缀都折成常量（夹具不链 libm，漏折即链接失败）。long double
/// 常量比较仅在能无损降到 f64 时才折，夹具用 1e18 验证无损路径。
#[test]
#[cfg(unix)]
fn rounding_constants_fold() {
    let src = include_str!("../fixtures/c/rounding_const_fold.c");
    let (out, exe) = run_compile_and_run("rounding-const-fold", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "取整族常量折叠语义错误或有未折叠的 libm 引用");
    let _ = fs::remove_file(&exe);
}

/// 取整族对整值实参的恒等折叠：ceil/floor/trunc/lround 等的实参是
/// 整型变量时，与 i1 或 (RET)(FP)i1 比较整条折成常量（夹具的
/// link_failure 只声明不定义，漏折即链接失败）。整值分析走保守区间，
/// lroundf(i1) 与裸 i1 这类不恒等形态不得误折。
#[test]
#[cfg(unix)]
fn integral_arg_rounding_fold() {
    let src = include_str!("../fixtures/c/integral_arg_fold.c");
    let (out, exe) = run_compile_and_run("integral-arg-fold", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "取整族整值恒等折叠语义错误或有未折叠的 link_failure 引用");
    let _ = fs::remove_file(&exe);
}

/// isinf_sign 布尔化恒等折叠：isinf_sign(x) 的四种上下文（与手写
/// isinf/signbit 三元链比较、(_Bool) 转换、!=0 判定、三元条件）在
/// float/double/long double 下都折成常量（夹具的 link_failure 只声明
/// 不定义，漏折即链接失败）；另带 ±0/±1/±Inf/NaN 边界值上的运行时锁，
/// 验证展开式的求值与 GCC 语义一致。
#[test]
#[cfg(unix)]
fn isinf_sign_bool_fold() {
    let src = include_str!("../fixtures/c/isinf_sign_fold.c");
    let (out, exe) = run_compile_and_run("isinf-sign-fold", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "isinf_sign 布尔化折叠语义错误或有未折叠的 link_failure 引用");
    let _ = fs::remove_file(&exe);
}

/// -ffast-math 下 sqrt/cbrt/pow 组合的代数规范化：根套根（4 族）、
/// pow(根) 与根(pow)（各 2 族）、pow(pow)、根乘根与 pow 乘 pow，共 12 族
/// 判据在 double/float/long double 下必须与手写等价式结构同构后折成常量
/// （夹具的 link_failure 只声明不定义，漏折即链接失败）；另带运行时锁。
/// 同一夹具不给 -ffast-math 必须链接失败——改写只在放宽数学语义下启用
///（后者是非负底/NaN 等实数代数前提的守门，不能被默认真值打开）。
#[test]
fn power_ident_fold() {
    let src = include_str!("../fixtures/c/power_ident_fold.c");
    let (out, exe) =
        run_compile_and_run_flags("power-ident-fold", src, &["-O2", "-ffast-math", "-lm"]);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "power 代数规范化语义错误或有未折叠的 link_failure 引用");
    let _ = fs::remove_file(&exe);
    // 守门：无 -ffast-math 时不得做代数规范化，link_failure 引用必须留下。
    let (out, exe) = run_compile_and_run_flags("power-ident-fold-nofm", src, &["-O2", "-lm"]);
    assert!(
        !out.status.success(),
        "无 -ffast-math 时不得折叠 power 代数恒等（link_failure 应留下）"
    );
    let _ = fs::remove_file(&exe);
}

/// 奇偶数学内建的 -ffast-math 规范化：F(-x) 偶函数折成 F(x)、
/// 奇函数折成 -F(x)，link_error 引用必须整条消失（dg-do link 判据）。
#[test]
fn builtin_symmetry_fold() {
    let src = include_str!("../fixtures/c/builtin_symmetry_fold.c");
    let (out, exe) = run_compile_and_run_flags("builtin-symmetry", src, &["-ffast-math", "-lm"]);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "奇偶规范化语义错误或有未折叠的 link_error 引用");
    let _ = fs::remove_file(&exe);
    // 守门：无 -ffast-math 时不得做奇偶规范化，link_error 引用必须留下。
    let (out, exe) = run_compile_and_run_flags("builtin-symmetry-nofm", src, &["-lm"]);
    assert!(!out.status.success(), "无 -ffast-math 时不得折叠奇偶恒等（link_error 应留下）");
    let _ = fs::remove_file(&exe);
}

/// const 内建的自反比较折叠（builtin-attr-1）：F(x) != F(x) 必须整条
/// 消失，link_failure 引用不得留下；浮点侧依赖 -ffast-math。
#[test]
fn builtin_const_fold() {
    let src = include_str!("../fixtures/c/builtin_const_fold.c");
    let (out, exe) = run_compile_and_run_flags("builtin-const", src, &["-ffast-math", "-lm"]);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "自反比较未折叠或结果错");
    let _ = fs::remove_file(&exe);
    // 守门：无 -ffast-math 时浮点/NaN 自反不得成立，link_failure 应留下。
    let (out, exe) = run_compile_and_run_flags("builtin-const-nofm", src, &["-lm"]);
    assert!(!out.status.success(), "无 -ffast-math 时不得折叠浮点自反比较");
    let _ = fs::remove_file(&exe);
}

/// fast-math 下 exp/log 各族及其反函数的单调比较等价；局部被改写或逃逸时不得折叠。
#[test]
fn log_exp_ident_fold() {
    let src = include_str!("../fixtures/c/log_exp_ident_fold.c");
    let (out, exe) =
        run_compile_and_run_flags("log-exp-ident", src, &["-O2", "-ffast-math", "-lm"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "compile: {stderr}");
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "exp/log 比较折叠错误或稳定性守门失效");
    let _ = fs::remove_file(&exe);
    let (out, exe) = run_compile_and_run_flags("log-exp-ident-nofm", src, &["-O2", "-lm"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "无 -ffast-math 时不得折叠 exp/log 比较");
    assert!(stderr.contains("link_error"), "预期留下 link_error 引用: {stderr}");
    let _ = fs::remove_file(&exe);
}

/// fast-math sqrt 零比较、即时存储转发及稳定性守门。
#[test]
fn sqrt_comparison_fold() {
    let src = include_str!("../fixtures/c/sqrt_comparison_fold.c");
    for opt in ["-O0", "-O2"] {
        let (out, exe) =
            run_compile_and_run_flags("sqrt-comparison-fold", src, &[opt, "-ffast-math", "-lm"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{opt}: compile failed: {stderr}");
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(rc, 0, "{opt}: sqrt 零比较折叠错误");
    }

    let (out, exe) = run_compile_and_run_flags("sqrt-comparison-fold-nofm", src, &["-lm"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "无 -ffast-math 时不得折叠 sqrt 零比较");
    assert!(stderr.contains("link_error"), "预期留下 link_error 引用: {stderr}");
    let _ = fs::remove_file(&exe);

    let guards = [
        (
            "modified",
            r#"
extern void link_error(int);
extern double sqrt(double);
void f(double x) {
    double root = sqrt(x);
    root = 1.0;
    if (root < 0.0) link_error();
}
"#,
        ),
        (
            "addr-taken",
            r#"
extern void link_error(int);
extern double sqrt(double);
void f(double x) {
    double root = sqrt(x);
    double *p = &root;
    if (root < 0.0 || *p != root) link_error();
}
"#,
        ),
        (
            "side-effect",
            r#"
extern void link_error(int);
extern double sqrt(double);
void f(double x) {
    double root = sqrt(x++);
    if (root < 0.0) link_error();
}
"#,
        ),
        (
            "compound-store",
            r#"
extern void link_error(int);
extern double sqrt(double);
void f(double x, int *res) {
    double root = sqrt(x);
    res[0] += root < 0.0;
    if (res[0]) link_error();
}
"#,
        ),
        (
            "shadowed-sqrt",
            r#"
extern void link_error(int);
double sqrt(double x) { return x + 1.0; }
void f(double x) {
    double root = sqrt(x);
    if (root < 0.0) link_error();
}
"#,
        ),
    ];
    for (name, guarded) in guards {
        let (out, exe) = run_compile_and_run_flags(name, guarded, &["-O0", "-ffast-math", "-lm"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name}: 不稳定的 sqrt 值被折叠");
        assert!(stderr.contains("link_error"), "{name}: 预期留下 link_error 引用: {stderr}");
        let _ = fs::remove_file(&exe);
    }
}

#[test]
fn va_arg_pack_len_inline() {
    let src = include_str!("../fixtures/c/va_arg_pack_len_inline.c");
    for opt in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("va-arg-pack-len-inline", src, &[opt]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{opt}: compile failed: {stderr}");
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(rc, 0, "{opt}: 包长度、空包转发或实参副作用错误");
    }
}

#[test]
fn va_arg_pack_body_inline() {
    let src = include_str!("../fixtures/c/va_arg_pack_body_inline.c");
    for opt in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("va-arg-pack-body-inline", src, &[opt]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{opt}: compile failed: {stderr}");
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(rc, 0, "{opt}: 复杂变参体、嵌套包转发或实参副作用错误");
    }
}

/// 同一基对象 + 已知字节偏移的指针比较要在默认档折掉（pr15791-1/2）：
/// 数组退化、结构成员、零长元素数组的地址恒等，link_error 引用必须消失。
#[test]
fn ptr_addr_identity() {
    let src = include_str!("../fixtures/c/ptr_addr_identity.c");
    let (out, exe) = run_compile_and_run("ptr-addr-identity", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "地址恒等未折叠或结果错");
    let _ = fs::remove_file(&exe);
}

/// __builtin_shuffle 的掩码按元素类型解释：signed char 掩码里的 -1
/// 要按下标元素数取模，512 元素拼接中选 511 而不是零扩展的 255
/// （pr128080）；无符号掩码仍是正数，不得改动。
#[test]
fn shuffle_signed_mask() {
    let src = include_str!("../fixtures/c/shuffle_signed_mask.c");
    let (out, exe) = run_compile_and_run("shuffle-signed-mask", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "掩码符号扩展错误或回绕结果错");
    let _ = fs::remove_file(&exe);
}

/// 单赋值复制传播（tree-ssa/pr20913）：`b = a` 之后 `a == b` 恒真，
/// 第一段 else 删掉后局部 `x` 只剩一条写，第二段 `x == c` 才跟着
/// 恒真。夹具两处 link_error 都无定义，漏掉任何一处即链接失败。
#[test]
fn copy_prop_param_branch() {
    let src = include_str!("../fixtures/c/copy_prop_param_branch.c");
    let (out, exe) = run_compile_and_run_flags("copy-prop-param-branch", src, &["-O2"]);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "复制传播未接上死分支或结果错");
    let _ = fs::remove_file(&exe);
}

/// 32 位有符号取负先按 32 位回绕再宽化（tree-ssa/negneg-4）：后端若在
/// 64 位宽度上取负，`(long long)(-x)` 在 x = INT_MIN 时会丢掉符号。
#[test]
fn neg_widen_wrap() {
    let src = include_str!("../fixtures/c/neg_widen.c");
    let (out, exe) = run_compile_and_run_flags("neg-widen", src, &["-O2"]);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "32 位取负的宽度/符号扩展错");
    let _ = fs::remove_file(&exe);
}

/// 变量符号别名（`alias("target")`）：别名不分配存储，读写都落在目标上。
/// -O0 走 ET_EXEC 的全局表，-O2 额外经过 `cross_variable_dce`——后者曾经
/// 把只被别名引用的目标当成“没人用”删掉（tree-ssa/ssa-fre-42）。
#[test]
fn var_alias_resolves_to_target() {
    let src = include_str!("../fixtures/c/var_alias.c");
    for opt in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("var-alias", src, &[opt]);
        assert!(out.status.success(), "compile {opt}: {}", String::from_utf8_lossy(&out.stderr));
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "{opt}: 别名读到了自己的存储或目标被 DCE 删掉");
        let _ = fs::remove_file(&exe);
    }
}

/// 含 VLA 成员的结构体按值传参：形参是调用方对象的独立副本，大小为
/// 运行时值（torture/pr92088-1）。按静态 8 字节传参会踩坏调用方栈。
#[test]
fn vm_struct_param_by_value() {
    let src = include_str!("../fixtures/c/vm_struct_param.c");
    for opt in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("vm-struct-param", src, &[opt]);
        assert!(out.status.success(), "compile {opt}: {}", String::from_utf8_lossy(&out.stderr));
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "{opt}: VM 结构体形参的副本被写穿或内容不对");
        let _ = fs::remove_file(&exe);
    }
}

/// 直线内存转发（store → load）：pr2480 的跨成员存储、ssa-fre-61 的等值
/// 别名存储、20040721-1 的双分支同值都在编译期折掉（link_error 无定义）；
/// 位域/联合体打包成员与带调用的表达式是反向守门，代错即链接失败或
/// 运行期校验失败。
#[test]
fn mem_forward() {
    let src = include_str!("../fixtures/c/mem_forward.c");
    let (out, exe) = run_compile_and_run_flags("mem-forward", src, &["-O2"]);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "内存转发未接上死分支或守门用例被误代");
    let _ = fs::remove_file(&exe);
}

/// 未初始化静态整型的零值可消掉链接期死分支；局部指针链不构成逃逸，
/// 但跨函数写入的符号必须保留真实读取。
#[test]
#[cfg(unix)]
fn static_zero_scalar_conditions() {
    let src = r#"
        extern void link_error(void);
        static int zero;
        static int written;

        __attribute__((noinline)) void set_written(void) { written = 1; }
        __attribute__((noinline)) int read_written(void) { return written != 1; }

        void zero_guard(void) {
            if (zero)
                link_error();
            int *g = &zero;
            int **h = &g;
            int ***h1 = &h;
            (void)h1;
        }

        void zero_array_guard(void) {
            int *g = &zero;
            int **h[1] = {&g};
            (void)h;
        }

        int main(void) {
            set_written();
            if (read_written())
                return 1;
            zero_guard();
            zero_array_guard();
            if (__builtin_constant_p(zero))
                return 2;
            return 0;
        }
    "#;
    for opt in ["-O1", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("static-zero-scalar", src, &[opt]);
        assert!(out.status.success(), "compile {opt}: {}", String::from_utf8_lossy(&out.stderr));
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "{opt}: 静态零值传播或反向守门失败");
        let _ = fs::remove_file(&exe);
    }
}

/// noreturn 调用后的死代码消除：abort/exit/_exit/_Exit 调用之后的
/// 同级语句必须一格码都不发（夹具里 link_failure 无定义，保留引用
/// 即链接失败）；同时死代码里的 label 是 goto 目标，必须照发。
#[test]
#[cfg(unix)]
fn noreturn_dead_code() {
    let src = include_str!("../fixtures/c/noreturn_dead_code.c");
    let (out, exe) = run_compile_and_run("noreturn-dead-code", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "noreturn 后仍有死调用或 goto 目标被丢");
    let _ = fs::remove_file(&exe);
}

/// fma 常量折叠的溢出/下溢闸门：结果在目标格式下溢出成 Inf、
/// 或非零值下溢成 0 时必须**不**折成常量（GCC 的 real_from_mpfr
/// 失败面），__builtin_constant_p 要判 0；正常值则必须折成常量
/// （夹具不链 libm，漏折即链接失败）。
#[test]
#[cfg(unix)]
fn fma_overflow_const_p() {
    let src = include_str!("../fixtures/c/fma_const_p.c");
    let (out, exe) = run_compile_and_run("fma-const-p", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "fma 溢出/下溢的常量判定错误或有未折叠的 libm 引用");
    let _ = fs::remove_file(&exe);
}

/// logb/significand/浮点分类谓词的常量折叠：logb 走精确位型指数
/// （含次正规）、significand 取尾数、isnan/isinf/signbit 直接折常量，
/// 且 -NaN 类实参必须保持符号位。夹具不链 libm，漏折即链接失败。
#[test]
#[cfg(unix)]
fn logb_significand_const_fold() {
    let src = include_str!("../fixtures/c/logb_significand_fold.c");
    let (out, exe) = run_compile_and_run("logb-significand-fold", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "logb/significand 折叠值错误或有未折叠的 libm 引用");
    let _ = fs::remove_file(&exe);
}

/// inline asm `t`（x87）通道绑定 long double：全局/局部输入与全局/局部
/// 写回都必须走真 80-bit tbyte，输出与 gcc 逐字符一致、退出码 0。
/// 覆盖 REX 前缀顺序与全局读侧 movsd 两类根因修复。
#[test]
#[cfg(unix)]
fn ld80_asm_t_channel() {
    let src = include_str!("../fixtures/c/ld80_asm_t_channel.c");
    let (out, exe) = run_compile_and_run("ld80-asm-t-channel", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "t 通道判据未全中");
    let _ = fs::remove_file(&exe);
}

/// inline asm `x`（SSE）通道绑定 float/double：全局/局部输入与写回全部
/// 形态必须正确，输出与 gcc 逐字符一致、退出码 0。
#[test]
#[cfg(unix)]
fn ld80_asm_x_channel() {
    let src = include_str!("../fixtures/c/ld80_asm_x_channel.c");
    let (out, exe) = run_compile_and_run("ld80-asm-x-channel", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "x 通道判据未全中");
    let _ = fs::remove_file(&exe);
}

/// long double 经 `x` 约束非法：dcc 必须以 E0311 诊断拒绝（对齐 gcc
/// "inconsistent operand constraints"），四处形态各一条且退出非 0。
#[test]
fn ld80_asm_x_rejects_long_double() {
    let dir = std::env::temp_dir();
    let tag = format!("dcc-ld80-asm-x-reject-{}", std::process::id());
    let src_path = dir.join(format!("{tag}.c"));
    let obj_path = dir.join(format!("{tag}.o"));
    // 负向夹具（本夹具就是期望 E0311 拒绝）属于 tests/fixtures/errors/：
    // 放在 fixtures/c/ 会被链接型语级测试当成待修债。
    fs::write(&src_path, include_str!("../fixtures/errors/ld80_asm_x_rejects_long_double.c"))
        .expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj_path)
        .arg(&src_path)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "must reject long double + x constraint:\n{stderr}");
    let count = stderr.matches("E0311").count();
    assert!(count >= 4, "expected >= 4 E0311 errors, got {count}:\n{stderr}");
    assert!(
        stderr.contains("inconsistent operand constraints"),
        "expected gcc-style message:\n{stderr}"
    );
    assert!(!stderr.to_lowercase().contains("panic"), "error path panicked:\n{stderr}");
    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&obj_path);
}

/// 浮点存储路径: double/float 数组下标、解引用、struct 字段赋值
/// (值在 xmm0, 必须用 movss/movsd 而非 GP mov 存储)
#[test]
#[cfg(unix)]
fn m15_float_store_paths() {
    let src = include_str!("../fixtures/c/abi16_struct_extra.c");
    let (out, exe) = run_compile_and_run("m15-float-store-paths", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0);
    let _ = fs::remove_file(&exe);
}

/// C23 constexpr 函数声明 (解析通过, 运行结果正确)
#[test]
#[cfg(unix)]
fn m15_constexpr_function() {
    let src = include_str!("../fixtures/c/constexpr.c");
    let (out, exe) = run_compile_and_run("m15-constexpr", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0);
    let _ = fs::remove_file(&exe);
}

// 预处理器补齐
// __COUNTER__ 单调递增, 跨宏嵌套仍保持唯一
#[test]
#[cfg(unix)]
fn m19_counter_monotonic() {
    let src = include_str!("../fixtures/c/counter.c");
    let (out, exe) = run_compile_and_run("m19-counter", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "__COUNTER__ should produce 0,1,2");
    let _ = fs::remove_file(exe);
}

/// `double _Complex` 类型说明符 (C99 complex.h 形式)
/// 此前 parse_type_mode 第二 loop 的 KwDouble arm 带 `break;`
/// 提前退出, 导致 `_Complex` 后续修饰符被外层误判为 declarator.
/// 现已去掉 break, 允许 `float _Complex` / `double _Complex` /
/// `long double _Complex` 自由组合.
#[test]
fn double_complex_decl_run_returns_zero() {
    let source = include_str!("../fixtures/c/complex_decl.c");
    let (output, exe) = run_compile_and_run("double-complex-decl", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "double_complex_decl should return 0, got {rc}");
}

/// _Complex 字面量 (4.0i) + __real__/__imag__ 关键字 (Section 9)
/// 新增虚数后缀、__real__/__imag__ 一元运算符、__extension__ 表达式前缀
/// 覆盖: 虚数字面量初始化、标量 real/imag、_Complex_I 宏、复数算术、
/// 一元负、整数虚数、非 lvalue 表达式、赋值路径、标量初始化 complex
#[test]
fn complex_literal_run_returns_zero() {
    let source = include_str!("../fixtures/c/complex_literal.c");
    let (output, exe) = run_compile_and_run("complex-literal", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "complex_literal should return 0, got {rc}");
}

/// _Imaginary 类型基本测试 (C99 6.2.5)
/// 覆盖: sizeof、__imag__/__real__ 提取、imag±imag 算术、一元取负
#[test]
fn imaginary_basic_run_returns_zero() {
    let source = include_str!("../fixtures/c/imaginary_basic.c");
    let (output, exe) = run_compile_and_run("imaginary-basic", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "imaginary_basic should return 0, got {rc}");
}

/// L'x' 宽字符字面量 (Section 11)
/// 新增 TokKind::WideCharLit, lexer 在 `L` 标识符后看到
/// `'` 时走宽字符路径; 解析层复用 parse_wide_str 输出 UTF-32LE.
#[test]
fn wide_char_literal_run_returns_zero() {
    let source = include_str!("../fixtures/c/wide_lit.c");
    let (output, exe) = run_compile_and_run("wide-char-literal", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "wide_char_literal should return 0, got {rc}");
}

/// fenv.h 运行时调用 (Section 11.2)
/// feclearexcept / fegetround / fesetround / feraiseexcept / fetestexcept
/// 由 dcc 内联为 MXCSR 指令序列, 不依赖 libm 符号 (host 链接无需 -lm,
/// freestanding 场景可用). 编译并运行, 期望返回 0.
#[test]
fn fenv_runtime_calls_compile_and_run() {
    let source = include_str!("../fixtures/c/fenv.c");
    let (output, exe) = run_compile_and_run("fenv-runtime", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "fenv runtime calls should return 0, got {rc}");
}

/// FENV_ACCESS 运行时语义 (Section 11.2)
/// #pragma STDC FENV_ACCESS ON + -O2: 浮点运算不被编译期折叠 (舍入模式
/// 在运行时被 fesetround 改变), fesetround 调用不被 SSA 重建丢弃.
/// 编译运行期望返回 0.
#[test]
fn fenv_access_rounding_mode_affects_runtime_arith() {
    let source = include_str!("../fixtures/c/fenv_round.c");
    let (output, exe) = run_compile_and_run_flags("fenv-rounding", source, &["-O2"]);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(
        rc, 0,
        "rounding mode should affect runtime division under FENV_ACCESS, got {rc}"
    );
}

/// 复杂数学 cproj / cabs / carg libm 转发 (Section 11 P0.3).
/// 编译 fixtures/c/complex_libm.c, 验证 .o 引用 cproj / cabs / carg
/// 作为 undefined symbol (留给 host gcc -lm 解析), 然后链接运行.
#[test]
fn complex_libm_fixture_runs() {
    let src = include_str!("../fixtures/c/complex_libm.c");
    let (compile, code) = run_host_link_and_run_with("complex-libm", src, &["-lm"]);
    if code != 0 {
        let stderr = String::from_utf8_lossy(&compile.stderr);
        panic!("complex_libm fixture exit={code}, expected 0\ndcc stderr: {stderr}");
    }
}

/// 无符号整数 ↔ 浮点转换 codegen 运行期验证.
/// 覆盖:
///   - unsigned int (<=32bit) → float/double (零扩展 + cvtsi2ss/sd)
///   - unsigned long (64bit) → float/double (shr+convert+double 算法)
///   - float/double → unsigned int (<=32bit) (cvttss2si + 负值钳位 + 截断)
///   - float/double → unsigned long (cvttss2si + 2^64 校正)
#[test]
fn unsigned_float_conversion_runtime() {
    let src = "\
int main(void) {
    /* unsigned int → float/double */
    unsigned int u = 4000000000u; /* > INT32_MAX */
    float f = (float)u;
    double d = (double)u;
    if (f < 3.9e9f || f > 4.1e9f) return 1;
    if (d < 3.9e9 || d > 4.1e9) return 2;

    /* unsigned long → double */
    unsigned long ul = 13835058055282163712ul; /* ~1.38e19, > INT64_MAX */
    double d2 = (double)ul;
    if (d2 < 1.3e19 || d2 > 1.5e19) return 3;

    /* float → unsigned int */
    float f2 = 300.7f;
    unsigned int u2 = (unsigned int)f2;
    if (u2 != 300) return 4;

    /* double → unsigned int */
    double d3 = 65000.9;
    unsigned int u3 = (unsigned int)d3;
    if (u3 != 65000) return 5;

    /* negative float → unsigned int (clamp to 0) */
    float f3 = -1.5f;
    unsigned int u4 = (unsigned int)f3;
    if (u4 != 0) return 6;

    /* double → unsigned long (value > INT64_MAX) */
    double d4 = 1.0e19;
    unsigned long ul2 = (unsigned long)d4;
    if (ul2 < 9000000000000000000ul) return 7;

    /* small unsigned → float */
    unsigned char uc = 200;
    float f4 = (float)uc;
    if (f4 < 199.0f || f4 > 201.0f) return 8;

    /* unsigned short → double */
    unsigned short us = 60000;
    double d5 = (double)us;
    if (d5 < 59999.0 || d5 > 60001.0) return 9;

    return 0;
}
";
    let (out, exe) = run_compile_and_run("unsigned-float-conv", src);
    assert!(
        out.status.success(),
        "unsigned-float-conv compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "unsigned-float-conv runtime check failed (rc={rc})");
}

/// Assign 通用 lvalue 回退 codegen 验证:
/// 覆盖 Cast-lvalue (`(type)expr = val`) 和嵌套 member access (`func().field = val`).
/// 这些左值形式不走 Ident/Index/Deref/Member/Real/Imag 显式分支,
/// 而应通过 gen_lvalue_addr 通用回退路径正确存储.
#[test]
fn assign_generic_lvalue_fallback_runtime() {
    let src = "\
struct Point { int x, y; };
struct Point make_point(int x, int y) {
    struct Point p;
    p.x = x;
    p.y = y;
    return p;
}
int main(void) {
    /* 嵌套 member access: 函数返回值直接访问字段 */
    struct Point pts[2];
    pts[0] = make_point(1, 2);
    pts[1] = make_point(3, 4);
    if (pts[0].x != 1 || pts[0].y != 2) return 1;
    if (pts[1].x != 3 || pts[1].y != 4) return 2;

    /* 指针 member access 通过函数返回 */
    struct Point arr[1];
    arr[0] = make_point(10, 20);
    struct Point *p = arr;
    if (p->x != 10 || p->y != 20) return 3;

    /* 复合赋值通过指针解引用 */
    int val = 42;
    int *ip = &val;
    *ip = 100;
    if (val != 100) return 4;

    /* 数组索引赋值通过指针 */
    int nums[3] = {0, 0, 0};
    int *np = nums;
    np[0] = 10;
    np[1] = 20;
    np[2] = 30;
    if (nums[0] != 10 || nums[1] != 20 || nums[2] != 30) return 5;

    return 0;
}
";
    let (out, exe) = run_compile_and_run("assign-generic-lvalue", src);
    assert!(
        out.status.success(),
        "assign-generic-lvalue compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "assign-generic-lvalue runtime check failed (rc={rc})");
}

/// 内存 lvalue 自增/自减 codegen 运行期验证: (*p)++ / a[i]-- /
/// p->f++ / 前缀+后缀 + 指针步长, 均应产生真实读-改-写.
#[test]
fn incdec_memory_lvalue_runtime() {
    let src = "\
int main(void) {
    int a[4] = {1, 2, 3, 4};
    int *p = &a[1];
    (*p)++;          // a[1] = 3
    a[2]--;          // a[2] = 2
    ++a[0];          // a[0] = 2
    int old = a[3]++; // old = 4, a[3] = 5
    if (a[0] != 2 || a[1] != 3 || a[2] != 2 || a[3] != 5 || old != 4)
        return 1;
    struct S { int f; } s = {7};
    struct S *sp = &s;
    sp->f++;         // s.f = 8
    if (s.f != 8) return 2;
    // 指针自增: 步长 = 元素大小
    int *q = &a[0];
    q++;             // q = &a[1]
    if (*q != 3) return 3;
    return 0;
}
";
    let (out, exe) = run_compile_and_run("incdec-mem-lvalue", src);
    assert!(
        out.status.success(),
        "incdec memory lvalue compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "incdec memory lvalue runtime mismatch, rc = {rc}");
}

/// 数组到指针衰减 (array-to-pointer decay) 回归: 值上下文中数组标识符
/// 必须衰减为首元素地址, 而非读取 a[0] 的值。
/// 覆盖: 局部/全局/static 数组初始化、函数实参、条件表达式、字符串、
/// 以及 8B/16B 数组作为指针函数返回值 (16B 走聚合路径需显式衰减)。
#[test]
fn array_decay_value_contexts() {
    let src = "\
int g[2] = {10, 20};
static int arr_static[2] = {7, 8};
int *return_global(void) { return g; }
int *return_local8(void) { int a[2] = {5, 6}; return a; }
int *return_local16(void) { int a[4] = {7, 8, 9, 10}; return a; }
int use_arr(int *p) { return p[0]; }
int main(void) {
    // 局部数组初始化衰减
    int a[3] = {1, 2, 3};
    int *q = a;
    if (q != a) return 1;
    // 全局数组初始化衰减
    int *p = g;
    if (p != g) return 2;
    // 全局数组作为函数实参 (隐式衰减)
    if (use_arr(g) != 10) return 3;
    // 字符串字面量初始化
    char *s = \"hi\";
    if (s[0] != 'h' || s[1] != 'i') return 4;
    // 函数返回数组地址 (8B 数组, 走标量返回路径)
    if (return_global() != g) return 5;
    if (*return_local8() != 5) return 6;
    // 16B 数组返回: 必须衰减为指针, 不能按聚合值返回 (读内容)
    if (*return_local16() != 7) return 7;
    // static 数组初始化衰减
    int *sp = arr_static;
    if (sp != arr_static) return 8;
    // 条件表达式中数组衰减
    int *c = 1 ? g : a;
    if (c != g) return 9;
    return 0;
}
";
    let (out, exe) = run_compile_and_run("array-decay", src);
    assert!(
        out.status.success(),
        "array decay compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "array decay runtime mismatch, rc = {rc}");
}

// milestone tests

/// Hello World — compile a single-file C program with stdio.h
/// and printf, link with host gcc, verify stdout output.
#[test]
#[cfg(unix)]
fn m1_1_hello_world() {
    let src = include_str!("../fixtures/c/hello.c");
    let (out, code) = run_host_link_and_run("m1-1-hello", src);
    assert!(
        out.status.success(),
        "m1_1_hello compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "m1_1_hello exit code = {code}");
}

/// M1.1b: Hello World — verify stdout contains "Hello, World!".
#[test]
#[cfg(unix)]
fn m1_1_hello_stdout() {
    let dir = std::env::temp_dir();
    let src_path = dir.join(format!("dcc-m1-1-stdout-{}.c", std::process::id()));
    let obj_path = dir.join(format!("dcc-m1-1-stdout-{}.o", std::process::id()));
    let exe_path = dir.join(format!("dcc-m1-1-stdout-{}", std::process::id()));
    let src = include_str!("../fixtures/c/hello.c");
    fs::write(&src_path, src).expect("write");
    let compile = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj_path)
        .arg(&src_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&src_path);
    assert!(
        compile.status.success(),
        "compile: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let link = host_gcc_command()
        .args(["-o"])
        .arg(&exe_path)
        .arg(&obj_path)
        .output()
        .expect("run gcc");
    let _ = fs::remove_file(&obj_path);
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    #[cfg(unix)]
    {
        let _ = fs::set_permissions(&exe_path, fs::Permissions::from_mode(0o755));
    }
    let run = Command::new(&exe_path).output().expect("run");
    let _ = fs::remove_file(&exe_path);
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains("Hello, World!"), "stdout = {stdout:?}");
}

/// multi-file compilation — compile two .c files separately,
/// link together, verify extern/static linkage works correctly.
#[test]
#[cfg(unix)]
fn m1_2_multi_file() {
    let dir = std::env::temp_dir();
    let helper_src = include_str!("../fixtures/c/helper.c");
    let main_src = include_str!("../fixtures/c/main.c");
    let h_path = dir.join(format!("dcc-m1-2-h-{}.c", std::process::id()));
    let m_path = dir.join(format!("dcc-m1-2-m-{}.c", std::process::id()));
    let h_obj = dir.join(format!("dcc-m1-2-h-{}.o", std::process::id()));
    let m_obj = dir.join(format!("dcc-m1-2-m-{}.o", std::process::id()));
    let exe = dir.join(format!("dcc-m1-2-{}", std::process::id()));
    fs::write(&h_path, helper_src).expect("write helper");
    fs::write(&m_path, main_src).expect("write main");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let c1 = Command::new(dcc)
        .args(["-c", "-o"])
        .arg(&h_obj)
        .arg(&h_path)
        .output()
        .expect("dcc");
    let _ = fs::remove_file(&h_path);
    assert!(c1.status.success(), "helper compile: {}", String::from_utf8_lossy(&c1.stderr));
    let c2 = Command::new(dcc)
        .args(["-c", "-o"])
        .arg(&m_obj)
        .arg(&m_path)
        .output()
        .expect("dcc");
    let _ = fs::remove_file(&m_path);
    assert!(c2.status.success(), "main compile: {}", String::from_utf8_lossy(&c2.stderr));
    let link = host_gcc_command()
        .args(["-o"])
        .arg(&exe)
        .arg(&h_obj)
        .arg(&m_obj)
        .output()
        .expect("gcc link");
    let _ = fs::remove_file(&h_obj);
    let _ = fs::remove_file(&m_obj);
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    #[cfg(unix)]
    {
        let _ = fs::set_permissions(&exe, fs::Permissions::from_mode(0o755));
    }
    let run = Command::new(&exe).output().expect("run");
    let _ = fs::remove_file(&exe);
    assert!(run.status.success(), "run failed");
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("sum=7")
            && stdout.contains("sq=25")
            && stdout.contains("ctr=3")
            && stdout.contains("loc=100"),
        "unexpected stdout: {stdout:?}"
    );
}

// milestone tests

/// type system - sizeof/alignof for all basic types
/// matches gcc on x86_64 Linux.
#[test]
#[cfg(unix)]
fn m2_1_type_system() {
    let src = include_str!("../fixtures/c/types.c");
    let (out, code) = run_host_link_and_run("m2-1-types", src);
    assert!(
        out.status.success(),
        "m2_1 compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "type size/align checks failed (exit={code})");
}

/// 声明符与类型模型的矩阵：形参衰减、指针指数组（形参与 typedef）、函数指针数组。
///
/// 这个夹具的存在理由：`int (*pa)[3]` 作为**形参**曾被建成 `Array(Ptr(Int),3)`
/// 而不是 `Ptr(Array(Int,3))`，于是 `pa[i][j]` 的步长与 `(*pa)[i]` 的衰减全错，
/// **连 -O0 都是静默错值**（真因、取证与误归因的教训见 docs）。
///
/// 四个档位都跑：类型模型错不该只在某个 -O 档被暴露——实测它在 -O0 就错，而
/// 只在 -O2/-O3 跑的等价门禁（OPT-DIFF）当时因语料里没有这个形状而一路绿灯。
/// 每族同时钉 `sizeof` 与**一次带步长的写**：只看 sizeof 时正反两种结合可能
/// 巧合相等（8/16），只有按正确步长写出去才能分开。
#[test]
#[cfg(unix)]
fn decl_param_decay_matrix_holds_at_all_levels() {
    let src = include_str!("../fixtures/c/decl_param_decay.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        let (out, exe) = run_compile_and_run_flags("decl-param-decay", src, &[flag]);
        assert!(
            out.status.success(),
            "{flag}: 声明符矩阵夹具应能编译: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "{flag}: 声明符/类型模型矩阵不成立（bad-bitmask={rc}）");
        let _ = fs::remove_file(&exe);
    }
}

/// struct layout - bitfields, alignment, padding, packed,
/// aligned attribute, unions, flexible array members.
#[test]
#[cfg(unix)]
fn m2_2_struct_layout() {
    let src = include_str!("../fixtures/c/struct.c");
    let (out, code) = run_host_link_and_run("m2-2-struct", src);
    assert!(
        out.status.success(),
        "m2_2 compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "struct layout checks failed (exit={code})");
}

/// `t[i]->flex[j]`: 指针数组元素上的箭头 + 柔性数组成员下标。
///
/// 描述符里 `t[i]` 的基址是 StackSlotLoad (指针值已加载) 再叠 `i*8`, 物化
/// 结果是**第 i 个指针槽的地址**; 箭头臂旧判据只认 StackFrame /
/// GlobalSymbolAddr / ExprAddr, 把它误当成「指针值」, 于是漏掉一次解引用,
/// 发成 `t + i*8 + off(sym) + j`。字段偏移为 0 时 (`->len`) 恰好被掩盖,
/// 只有柔性数组/非首字段才暴露 —— 内核 scripts/kallsyms 的
/// insert_real_symbols_in_table 因此在 O2 内联后读栈垃圾, 生成的 token 表
/// 含控制字符, 汇编期报 unterminated string。
///
/// 同时钉住 `p->next->v` 与 `t[i]->field` (字段偏移 0): 前者描述符已是
/// 指针值, 修这条时若把 Member 也算进「槽地址」就会多一次解引用。
#[test]
#[cfg(unix)]
fn arrow_on_pointer_array_element_loads_slot() {
    let src = "struct se {\n\
               unsigned long long addr;\n\
               unsigned int len;\n\
               unsigned int start_pos;\n\
               unsigned int percpu_absolute;\n\
               unsigned char sym[] __attribute__((aligned(8)));\n\
               };\n\
               struct node { struct node *next; int v; };\n\
               static unsigned char seen[256];\n\
               static void fill(struct se **t, unsigned int n)\n\
               {\n\
                   unsigned int i, j;\n\
                   for (i = 0; i < n; i++)\n\
                       for (j = 0; j < t[i]->len; j++)\n\
                           seen[t[i]->sym[j]] = 1;\n\
               }\n\
               static int tail(struct node *p) { return p->next->v; }\n\
               int main(void)\n\
               {\n\
                   unsigned char raw[64];\n\
                   struct se *s = (struct se *)raw;\n\
                   struct se *tab[2];\n\
                   struct node n1, n2;\n\
                   unsigned int k;\n\
                   for (k = 0; k < sizeof(raw); k++) raw[k] = 0;\n\
                   s->len = 3;\n\
                   s->sym[0] = 'A'; s->sym[1] = 'B'; s->sym[2] = 'C';\n\
                   tab[0] = s; tab[1] = s;\n\
                   fill(tab, 2);\n\
                   if (!seen['A'] || !seen['B'] || !seen['C']) return 1;\n\
                   if (seen['D']) return 2;\n\
                   for (k = 0; k < 256; k++)\n\
                       if (k != 'A' && k != 'B' && k != 'C' && seen[k]) return 3;\n\
                   n2.next = 0; n2.v = 42; n1.next = &n2; n1.v = 7;\n\
                   if (tail(&n1) != 42) return 4;\n\
                   if (tab[1]->len != 3) return 5;\n\
                   return 0;\n\
               }\n";
    for flag in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("flex-ptr-slot-deref", src, &[flag]);
        assert!(
            out.status.success(),
            "{flag}: 应能编译: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(rc, 0, "{flag}: 指针数组元素箭头解引用错 (exit={rc})");
    }
}

/// 前向声明的 struct 在使用点回填完整定义 (运行期)。
/// struct 成员 / 早于定义的指针数组里的 `Late *` 是冻结副本, 占位不回填
/// 就让元素大小为 0, `p[i]` 全塌到 `p[0]` (SQLite 触发器 NEW./OLD.)。
#[test]
#[cfg(unix)]
fn incomplete_fwd_decl_member_stride_runtime() {
    let src = include_str!("../fixtures/c/incomplete_fwd_member_stride.c");
    let (out, code) = run_host_link_and_run("incomplete-fwd-stride", src);
    assert!(
        out.status.success(),
        "incomplete_fwd compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "forward-decl stride checks failed (exit=line {code})");
}

/// Bitfield runtime: read/write/sizeof for signed, unsigned,/// mixed, cross-container, and small container bitfields.
#[test]
#[cfg(unix)]
fn bitfield_runtime() {
    let src = include_str!("../fixtures/c/bitfield_runtime.c");
    let (out, code) = run_host_link_and_run("bitfield-rt", src);
    assert!(
        out.status.success(),
        "bitfield compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "bitfield runtime checks failed (exit={code})");
}

/// F1: bitfield write RMW temp slots must not clobber the
/// callee-saved spill region (rbx at -16(%r13) etc). Regression
/// for H1 in the x86_64 frame-offset-gatekeeper plan.
#[test]
#[cfg(unix)]
fn bitfield_rmw_header() {
    let src = include_str!("../fixtures/c/bitfield_rmw_header.c");
    let (out, code) = run_host_link_and_run("bitfield-rmw-header", src);
    assert!(
        out.status.success(),
        "bitfield_rmw_header compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "bitfield_rmw_header checks failed (exit={code})");
}

/// 回归：位域初始化列表的 3 个重写槽（地址/容器/新值）必须落在位域 RMW
/// 带里，不能写死在帧头的 callee-saved 保存区 -24/-32/-40。帧头收紧成
/// `16 + 8*cs + 8*temps` 后 `cs=0` 的函数帧头只剩 32B，那三个格会落进变量区，
/// 同一函数里多个位域结构体的初始化互相覆盖（gcc.c-torture bf64-1 一族）。
#[test]
#[cfg(unix)]
fn bitfield_init_list_uses_rmw_band() {
    let src = include_str!("../fixtures/c/bitfield_init_list_slots.c");
    for level in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("bitfield-init-list", src, &[level]);
        assert!(
            out.status.success(),
            "{level}: bitfield_init_list_slots 编译失败: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let (rc, stdout, _) = run_exe_bounded(&exe);
        let _ = std::fs::remove_file(&exe);
        assert_eq!(
            rc,
            0,
            "{level}: 位域初始化列表重写槽踩到了变量区/保存区（rc={rc}）{}",
            String::from_utf8_lossy(&stdout)
        );
    }
}

/// F1b: mixed bitfield write + inc/dec RMW nesting must not overlap
/// despite sharing the bf_rmw_depth counter. Regression for H1b.
#[test]
#[cfg(unix)]
fn bitfield_rmw_mixed_nest() {
    let src = include_str!("../fixtures/c/bitfield_rmw_mixed_nest.c");
    let (out, code) = run_host_link_and_run("bitfield-rmw-mixed-nest", src);
    assert!(
        out.status.success(),
        "bitfield_rmw_mixed_nest compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "bitfield_rmw_mixed_nest checks failed (exit={code})");
}

/// F3: deeply nested bitfield RMW must not wrap i8 offsets into
/// positive r13 displacements that stomp on the caller's frame.
/// Regression for H1/H2.
#[test]
#[cfg(unix)]
fn bitfield_rmw_deep_nest() {
    let src = include_str!("../fixtures/c/bitfield_rmw_deep_nest.c");
    let (out, code) = run_host_link_and_run("bitfield-rmw-deep-nest", src);
    assert!(
        out.status.success(),
        "bitfield_rmw_deep_nest compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "bitfield_rmw_deep_nest checks failed (exit={code})");
}

/// F4: escaping nested function + deep vector chain must not have the
/// trampoline band overlap the vector temp band (H3 fix, P2).
#[test]
#[cfg(unix)]
fn frame_band_tramp_vec() {
    let src = include_str!("../fixtures/c/frame_band_tramp_vec.c");
    let out = compile_only("frame-band-tramp-vec", src);
    assert!(
        out.status.success(),
        "frame_band_tramp_vec compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// F5: _Imaginary long double negation must go through x87 fchs (V1).
#[test]
#[cfg(unix)]
fn imaginary_ld_neg() {
    let src = include_str!("../fixtures/c/imaginary_ld_neg.c");
    let out = compile_only("imaginary-ld-neg", src);
    assert!(
        out.status.success(),
        "imaginary_ld_neg compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// F6: _Imaginary long double four-operand arithmetic must go through
/// x87 faddp/fsubrp/fmulp+fchs/fdivrp (V2).
#[test]
#[cfg(unix)]
fn imaginary_ld_arith() {
    let src = include_str!("../fixtures/c/imaginary_ld_arith.c");
    let out = compile_only("imaginary-ld-arith", src);
    assert!(
        out.status.success(),
        "imaginary_ld_arith compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// F7: named `_Imaginary long double` parameters must ABI-classify as X87
/// (V4 fix in tyclass.rs). Two-TU cross-gcc link is pinned in
/// c_abi_vararg::va_arg_mix_ild_param_cross_tu_gcc_interop; this test just
/// smoke-compiles both sides so we catch regressions in the ABI classification
/// early (compile-only, no link).
#[test]
#[cfg(unix)]
fn ild_param_smoke_compile() {
    let callee = include_str!("../fixtures/c/va_arg_mix/ild_param_callee.c");
    let caller = include_str!("../fixtures/c/va_arg_mix/ild_param_caller.c");
    let out_c = compile_only("ild-param-callee", callee);
    assert!(
        out_c.status.success(),
        "ild_param_callee compile failed: {}",
        String::from_utf8_lossy(&out_c.stderr)
    );
    let out_l = compile_only("ild-param-caller", caller);
    assert!(
        out_l.status.success(),
        "ild_param_caller compile failed: {}",
        String::from_utf8_lossy(&out_l.stderr)
    );
}

/// F8: V5 anti-regression for `conjl` / `_Complex long double` negation.
/// Four-opt-level gcc diff is pinned elsewhere; here we only smoke-compile so
/// the E1128 sret watermark reconcile hook (P1) stays green on real cld sites.
#[test]
#[cfg(unix)]
fn cld_va_arg_smoke_compile() {
    let src = include_str!("../fixtures/c/cld_va_arg.c");
    let out = compile_only("cld-va-arg", src);
    assert!(
        out.status.success(),
        "cld_va_arg compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// integer promotion and implicit conversion rules.
#[test]
#[cfg(unix)]
fn m2_3_integer_promotion() {
    let src = include_str!("../fixtures/c/promotion.c");
    let (out, code) = run_host_link_and_run("m2-3-promotion", src);
    assert!(
        out.status.success(),
        "m2_3 compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "promotion checks failed (exit={code})");
}

/// pointer operations - multi-level ptrs, function ptrs,
/// NULL, sizeof pointer types, pointer to struct members.
#[test]
#[cfg(unix)]
fn m2_4_pointers() {
    let src = include_str!("../fixtures/c/pointer.c");
    let (out, code) = run_host_link_and_run("m2-4-pointer", src);
    assert!(
        out.status.success(),
        "m2_4 compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "pointer checks failed (exit={code})");
}

/// Struct field aligned: __attribute__((aligned(N))) on struct fields
/// correctly affects layout padding and memory access offsets.
#[test]
#[cfg(unix)]
fn struct_field_aligned_codegen() {
    let src = include_str!("../fixtures/c/struct_field_aligned.c");
    let (out, exe) = run_compile_and_run("struct-field-aligned", src);
    assert!(
        out.status.success(),
        "struct field aligned compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(run_exe(&exe), 0, "struct field aligned checks failed");
    let _ = fs::remove_file(&exe);
}

/// statement expressions ({ ... }) GNU extension.
#[test]
#[cfg(unix)]
fn m3_3_statement_expressions() {
    let src = include_str!("../fixtures/c/stmt_expr.c");
    let (out, code) = run_host_link_and_run("m3-3-stmt-expr", src);
    assert!(
        out.status.success(),
        "m3_3 compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "statement expr checks failed (exit={code})");
}

/// VLA (variable-length arrays) and zero-length arrays.
#[test]
#[cfg(unix)]
fn m3_5_vla_zero_array() {
    let src = include_str!("../fixtures/c/vla.c");
    // 只跑 -O0/-O1：-O2/-O3 仍有一个已定位、未修的存量债（`check_opt_equivalence.sh`
    // 报为 OPT-DIFF，跳档与 -O0 不一致）。定位结果与新证据：触发者是 SSA 层 GVN，而两种
    // 「看上去合理」的修法（把数组类型临时值衰减成指针 / 不让数组结果参与值编号）
    // 都被实测否定，所以这里不能先把它当成已绿。
    for flag in ["-O0", "-O1"] {
        let (out, exe) = run_compile_and_run_flags("m3-5-vla", src, &[flag]);
        assert!(
            out.status.success(),
            "{flag} 编译失败: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let code = run_exe(&exe);
        assert_eq!(code, 0, "{flag}: VLA/zero-array 检查失败 (exit={code})");
        let _ = fs::remove_file(exe);
    }
}

#[test]
#[cfg(unix)]
fn c_arrow_member_store_offset_and_width() {
    // 回归测试: `ptr->field = val` 必须按字段偏移与宽度存储.
    // (虚继承实现中发现 dcc C 后端对 `->` 成员赋值退化为 4 字节 + 偏移 0)
    let src = r#"
struct S { int a; long x; };
void f(struct S* p) { p->x = 5; }
int main(void) {
    struct S s; s.a = 1; s.x = 0;
    f(&s);
    if (s.x != 5) return 1;
    if (s.a != 1) return 2;
    return 0;
}
"#;
    let (out, obj) = run_object_test("arrow-member-store", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-arrow-member-store-{}", std::process::id()));
    let link = host_gcc_command()
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = std::process::Command::new(&exe)
        .output()
        .expect("run arrow-member-store binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert!(
        run.status.success(),
        "run: exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

/// C89 函数类型参数 (C11 6.7.6.3p8): 参数声明为函数类型时调整为函数指针.
/// 内核 include/net/ipv6.h 的 ip6_append_data 以 `int getfrag(void*, char*, ...)`
/// 形式声明回调参数. 修复前 parse_params 报 E0001 (expected ')', got LParen).
#[test]
fn func_type_param_compiles() {
    let source = include_str!("../fixtures/c/func_type_param.c");
    let (output, obj) = run_object_test("func-type-param", source);
    let _ = fs::remove_file(obj);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// 全局静态初始化器链接期地址常量 (E1006 回归): 数组成员隐式数组退化
/// (utsname_sysctl.c) / &member_chain[i] (tracepoint.c) / (&x)->field
/// (watchdog.c cpumask_bits 宏展开) 三种形式.
#[test]
fn static_addr_const_init_compiles() {
    let source = include_str!("../fixtures/c/static_addr_const.c");
    let (output, obj) = run_object_test("static-addr-const", source);
    let _ = fs::remove_file(obj);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// 多维数组维度从内向外解析 (C11 6.7.6.2p4): char buf[2][8] 是 2 个 char[8].
/// 修复前 3 处维度解析从左到右包裹, sizeof buf[0]==2 (应为 8), 元素 stride
/// 错 (words[1] 按 1 字节步进读标量), 运行时越界/崩溃; 另覆盖参数多维数组
/// 退化 (int a[][3] -> int (*a)[3]) 与数组类型元素表达式退化 (C11 6.3.2.1p3).
#[test]
fn multi_dim_array_compiles_and_runs() {
    let source = include_str!("../fixtures/c/multi_dim_array.c");
    let (output, exe) = run_compile_and_run("multi-dim-array", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "multi_dim_array should return 0, got {rc}");
}

// 嵌套块重声明

/// 花括号包一层字符串字面量的字符数组（C11 6.7.9p14）：`static char a[] = { "hello" };`
/// 维度必须是 6 而不是「一项一个元素」的 1。旧实现让初始化器写 6 字节进 1 字节对象
/// （踩掉后面的静态变量），`sizeof(a) - 1` 退化成 0 —— 内核真实形态：
/// `fs/coredump.c` 的 `core_modes[]` 被 sysctl 报 `No maxlen`，整张表注册失败。
#[test]
fn braced_string_literal_array_dim() {
    let source = include_str!("../fixtures/c/braced_string_array.c");
    harness::assert_all_levels_match_gcc(
        "braced-string-array-dim",
        source,
        "`char a[] = { \"…\" }` 的维度/内容与 gcc 不一致",
    );
    let (output, exe) = run_compile_and_run("braced-string-array", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "braced string array should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// 指针目标的数组型复合字面量是**地址**（C11 6.3.2.1p3 退化），
/// 不是数组内容。内核形状：`#define CMDS(cmds...) (const u8 []){ cmds, 0 }`
/// 让 `ata_eh_cmd_timeout_table[].commands` 指向匿名命令字节表。旧行为把
/// `{0xec, 0xa1}` 这两字节当指针值 0xa1ec 写进 `.data` 且**不发重定位**，
/// kbuild23 首次 `ata_lookup_timeout_table()` 解引用即 #PF（CR2=0xa1ec）。
#[test]
fn ptr_decay_of_array_compound_literal_emits_relocation() {
    let source = include_str!("../fixtures/c/ptr_decay_compound_array.c");
    harness::assert_all_levels_match_gcc(
        "ptr-decay-compound-array",
        source,
        "指针目标的数组型复合字面量被当成内容铺进指针槽\
         （失败码：1/2/3/4=查表命中、5=顶层指针、6/7=指针数组元素）",
    );
    // 目标文件级证据：`.data` 里的指针槽必须有指向 `.L.compound.*` 的重定位。
    // 只跑通不够 —— 值碰巧小于 0x1000 时“内容当指针”也能跑过，但按道理
    // 数组内容根本不占地址空间，链接器不会给它重定位。
    let dir = env::temp_dir();
    let src = dir.join(format!("dcc-ptr-decay-{}.c", temp_tag()));
    let obj = dir.join(format!("dcc-ptr-decay-{}.o", temp_tag()));
    fs::write(&src, source).expect("write C fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=gnu23", "-O2", "-c", "-o"])
        .arg(&obj)
        .arg(&src)
        .output()
        .expect("run dcc -c");
    assert!(out.status.success(), "dcc -c stderr: {}", String::from_utf8_lossy(&out.stderr));
    let rel = Command::new("objdump")
        .args(["-r", "-j", ".data"])
        .arg(&obj)
        .output()
        .expect("objdump -r");
    let text = String::from_utf8_lossy(&rel.stdout);
    assert!(
        text.matches(".L.compound.").count() >= 4,
        ".data 应至少有 4 条指向 .L.compound.* 的重定位（tab[0]/tab[1]/head/rows[0]/rows[1]），实际:\n{text}"
    );
    let (output, exe) = run_compile_and_run("ptr-decay-compound-array", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "ptr-decay compound array should return 0, got {rc}");
    let _ = fs::remove_file(exe);
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(src);
}

/// 赋值表达式作数组下标时，下标必须是**赋值结果**（C11 6.5.16p3），
/// 不是左值地址；同时下标里赋值的副作用不能被常量折叠吞掉。
///
/// kbuild23 的真实现场：`clienttab[client->number = c] = client;`
/// （sound/core/seq/seq_clientmgr.c）被生成成 `imul $8,%rcx,%rcx`，
/// 其中 rcx 是 `&client->number` 而不是 c，首次执行即 GPF。
/// 第二个缺陷：`g[(s.n = 4) + 1]` 的赋值被 `compute_index_offset` 按常量
/// 折叠后整条 store 消失（-O0/-O1）。
#[test]
fn assign_expression_as_index_delivers_value_and_keeps_side_effect() {
    let source = include_str!("../fixtures/c/assign_as_index_value.c");
    harness::assert_all_levels_match_gcc(
        "assign-as-index-value",
        source,
        "赋值作下标时用左值地址缩放 / 下标副作用被常量折叠丢弃\
         （失败码：1-3=->、4-5=.、6-7=下标左值、8-9=解引用、10-11=归约、\
         12-13=指针数组内核原形、14-15=嵌套表达式、16=移位计数）",
    );
    let (output, exe) = run_compile_and_run("assign-as-index-value", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "assign-as-index-value should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// 嵌套块重声明: 内层块可遮蔽外层变量 (不同类型不报 E0007)
#[test]
fn nested_block_redecl_different_type_no_error() {
    let src = "\
int main(void) {
    int x = 10;
    {
        double x = 3.14;
        (void)x;
    }
    return (x == 10) ? 0 : 1;
}
";
    let (output, exe) = run_compile_and_run("nested-redecl-shadow", src);
    assert!(
        output.status.success(),
        "nested block redecl should compile: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "outer x should be 10, got {rc}");
    let _ = fs::remove_file(exe);
}

// 嵌套块重声明补充

/// 嵌套块重声明: 内层块遮蔽全局变量 (不同类型不报 E0007)
#[test]
fn nested_block_redecl_shadows_global() {
    let src = "\
int x = 100;
int main(void) {
    {
        double x = 3.14;
        if (x > 3.0) return 0;
    }
    return x == 100 ? 0 : 1;
}
";
    let (output, exe) = run_compile_and_run("nested-redecl-global", src);
    assert!(
        output.status.success(),
        "nested block redecl shadowing global should compile: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "inner x=3.14 > 3.0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// 嵌套块重声明: 多层嵌套遮蔽
#[test]
fn nested_block_redecl_multi_level() {
    let src = "\
int main(void) {
    int x = 1;
    {
        int x = 2;
        {
            int x = 3;
            if (x != 3) return 1;
        }
        if (x != 2) return 2;
    }
    if (x != 1) return 3;
    return 0;
}
";
    let (output, exe) = run_compile_and_run("nested-redecl-multi", src);
    assert!(
        output.status.success(),
        "multi-level nested redecl should compile: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "each scope should see its own x, got {rc}");
    let _ = fs::remove_file(exe);
}

// Semantic run tests: enum + type traits
#[test]
#[cfg(unix)]
/// Semantic enum: type traits runtime - 链接 + 运行, 逐条校验枚举类型属性.
///
/// 升级背景: 本测试原本只 compile-only + #[ignore] ("enum type traits runtime
/// 仍 TODO"). 夹具 tests/fixtures/cpp/semantic_run.cpp 现在把 underlying_type /
/// is_enum 退化成整数、底层类型尺寸与符号性、枚举量作数组维度等语义都写成
/// 运行期断言 (错一个就返回非 0), 因此与 cpp_enum_semantics_runtime 同构:
/// dcc -c -> host gcc 链接 -> 运行必须 exit 0.
fn semantic_enum_type_traits_runtime() {
    // Semantic run test: enum values, scoped enum, sizeof type properties
    let src = include_str!("../fixtures/cpp/semantic_run.cpp");
    let (out, obj) = run_cpp_object_test("semantic-enum-runtime", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-semantic-enum-runtime-{}", std::process::id()));
    let link = host_gcc_command()
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = std::process::Command::new(&exe)
        .output()
        .expect("run semantic enum binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert!(
        run.status.success(),
        "run: exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

/// Features 12/13: -fno-strict-aliasing and -fno-strict-overflow
#[test]
#[cfg(unix)]
fn strict_aliasing_overflow_flags() {
    let src = r#"
int func(int *p, long *q) {
    int x = *p;
    *q = 0;
    return x + *p;  /* With strict aliasing, could optimize to x + x */
}
int overflow_test(int x) {
    return x + 1 > x;  /* With strict overflow, always true */
}
"#;
    let tmp = std::env::temp_dir();
    let src_path = tmp.join("strict_flags.c");
    let obj_path = tmp.join("strict_flags.o");
    fs::write(&src_path, src).unwrap();
    // Test -fno-strict-aliasing
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-fno-strict-aliasing", "-O2", "-o"])
        .arg(&obj_path)
        .arg(&src_path)
        .output()
        .expect("run dcc -fno-strict-aliasing");
    assert!(
        output.status.success(),
        "no-strict-aliasing compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = fs::remove_file(&obj_path);

    // Test -fno-strict-overflow
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-fno-strict-overflow", "-O2", "-o"])
        .arg(&obj_path)
        .arg(&src_path)
        .output()
        .expect("run dcc -fno-strict-overflow");
    assert!(
        output.status.success(),
        "no-strict-overflow compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&obj_path);
}

// Multi-file parallel compilation

// QualType qualifier tests

/// QualType: const/volatile/restrict qualifiers compile and run correctly
#[test]
fn qual_type_compiles_and_runs() {
    let source = include_str!("../fixtures/c/qual_type.c");
    let (output, exe) = run_compile_and_run("qual-type", source);
    assert!(
        output.status.success(),
        "qual_type compile+run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "qual_type main() should return 0, got {rc}");
    let _ = fs::remove_file(&exe);
}

/// QualType: const/volatile/restrict qualifiers produce valid object code
#[test]
fn qual_type_object_code() {
    let source = include_str!("../fixtures/c/qual_type.c");
    let (output, obj) = run_object_test("qual-type-obj", source);
    let _ = fs::remove_file(obj);
    assert!(
        output.status.success(),
        "qual_type object compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// QualType: volatile variable survives optimization at -O2
#[test]
fn qual_type_volatile_survives_o2() {
    let source = "\
volatile int flag = 0;
int main(void) {
    flag = 1;
    return flag - 1;
}
";
    let (output, exe) = run_compile_and_run_flags("qual-volatile-o2", source, &["-O2"]);
    assert!(
        output.status.success(),
        "volatile O2 compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "volatile write/read must survive -O2, got rc={rc}");
    let _ = fs::remove_file(&exe);
}

/// QualType: syntax-only test for multi-level pointer qualifiers
#[test]
fn qual_type_multi_level_ptr_syntax() {
    let source = "\
const int *volatile *restrict p;
volatile const int **q;
int main(void) { return 0; }
";
    let output = run_syntax_test("qual-multi-ptr", source);
    assert!(
        output.status.success(),
        "multi-level pointer qualifiers failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// C89 multi-character character constant: 'ab' form
/// GCC-compatible big-endian concatenation: 'ab' = ('a' << 8) | 'b'
#[test]
fn multichar_const_syntax_ok() {
    let src = r#"
int a = 'ab';
int b = 'abc';
_Static_assert('ab' == 0x6162, "multi-char value");
_Static_assert('a' == 0x61, "single char value");
int main(void) { return 0; }
"#;
    let output = run_syntax_test("multichar-const", src);
    assert!(
        output.status.success(),
        "Multi-character constants should parse. stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// C89 multi-character constant runtime value verification
#[test]
fn multichar_const_run_returns_zero() {
    let source = include_str!("../fixtures/c/multichar_const.c");
    let (output, exe) = run_compile_and_run("multichar-const-run", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "multichar_const should return 0, got {rc}");
}

/// C89 void* implicit conversion to/from any object pointer type
/// C89 3.3.16, C99 6.3.2.3: void* is compatible with any pointer
#[test]
fn void_ptr_implicit_conversion_syntax_ok() {
    let source = include_str!("../fixtures/c/void_ptr_implicit.c");
    let output = run_syntax_test("void-ptr-implicit", source);
    assert!(
        output.status.success(),
        "void* implicit conversion should be accepted. stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// `void *` 的自增/自减与 `p ± n` 必须按**字节**步进（GCC/Clang 口径：
/// `sizeof(void) == 1`）。dcc 的 `Type::Void.size()` 是 0，x86_64 的指针缩放
/// 通路曾直接拿它当步长 ⇒ `void *p; p++` 发 `add $0`，指针原地不动。
///
/// 内核实测：`mm/maccess.c` 的 `strncpy_from_kernel_nofault` 循环里 `src++`
/// 被编译成 `src += 0`，`dst` 因此冲过调用方的 `char fname[64]` 踩穿内核栈
/// （fs/inode.c 的 dump_mapping，Oops 0002 落在栈顶页）。
#[test]
fn void_ptr_arithmetic_steps_one_byte() {
    let src = r#"
int main(void)
{
	static const char buf[] = "abcdefghij";
	void *p = (void *)buf;
	const void *q = (const void *)buf;
	long i;

	for (i = 0; i < 5; i++) {
		p++;
		q++;
	}
	if ((const char *)p - buf != 5) return 1;
	if ((const char *)q - buf != 5) return 2;
	if (*(const char *)q != 'f') return 3;
	/* p + n / p - n 同一口径 */
	if ((const char *)(p + 2) - buf != 7) return 4;
	if ((const char *)(p - 1) - buf != 4) return 5;
	if (*(const char *)(q + 1) != 'g') return 6;
	return 0;
}
"#;
    let (out, exe) = run_compile_and_run("void-ptr-arith-step", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "void* arithmetic compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "void* arithmetic must step one byte (rc={rc})");
}

/// C89 const correctness: assignment to const variable should be rejected
#[test]
fn const_assign_error() {
    let src = r#"
int main(void) {
    const int x = 10;
    x = 20;
    return 0;
}
"#;
    let output = run_syntax_test("const-assign-err", src);
    assert!(!output.status.success(), "Assignment to const variable should fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("read-only variable") || stderr.contains("E0030"),
        "Should report const assignment error. stderr: {}",
        stderr
    );
}

/// C89 const correctness: valid const usage should compile
#[test]
fn const_correct_syntax_ok() {
    let source = include_str!("../fixtures/c/const_correct.c");
    let output = run_syntax_test("const-correct", source);
    assert!(
        output.status.success(),
        "Valid const usage should compile. stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// C89 volatile semantics: volatile variables compile at all opt levels
#[test]
fn volatile_semantics_syntax_ok() {
    let source = include_str!("../fixtures/c/volatile_semantics.c");
    // Test at O0
    let output = run_syntax_test("volatile-semantics-o0", source);
    assert!(
        output.status.success(),
        "volatile semantics at O0. stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// C89 volatile: verify volatile qualifier is parsed and stored
#[test]
fn volatile_qualifier_parsed() {
    let src = r#"
volatile int g;
int main(void) {
    volatile int x = 1;
    int y = x;
    g = y;
    return 0;
}
"#;
    let output = run_syntax_test("volatile-qual", src);
    assert!(
        output.status.success(),
        "volatile qualifier should parse. stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// Floating-point exception support tests

/// Verify fenv.h functions compile and produce correct results.
/// Tests fegetround, fesetround, feclearexcept, feraiseexcept, fetestexcept.
#[test]
fn fenv_exception_functions_compile_and_run() {
    let src = r#"
#include <stdio.h>
#include <fenv.h>
int main(void) {
    // Test fegetround
    int round_mode = fegetround();
    printf("round=%d\n", round_mode);
    // Test feclearexcept + fetestexcept
    feclearexcept(FE_ALL_EXCEPT);
    int result = fetestexcept(FE_ALL_EXCEPT);
    printf("cleared=%d\n", result);
    // Test feraiseexcept + fetestexcept
    feraiseexcept(FE_INVALID);
    result = fetestexcept(FE_INVALID);
    printf("invalid=%d\n", result != 0);
    feclearexcept(FE_ALL_EXCEPT);
    return 0;
}
"#;
    let dir = std::env::temp_dir();
    let src_path = dir.join(format!("dcc-fenv-except-{}.c", std::process::id()));
    let bin_path = dir.join(format!("dcc-fenv-except-{}", std::process::id()));
    std::fs::write(&src_path, src).expect("write fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-o"])
        .arg(&bin_path)
        .arg(&src_path)
        .output()
        .expect("compile fenv test");
    let _ = std::fs::remove_file(&src_path);
    assert!(
        output.status.success(),
        "fenv compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let run = Command::new(&bin_path).output().expect("run binary");
    let _ = std::fs::remove_file(&bin_path);
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains("round=0"), "fegetround: {}", stdout);
    assert!(stdout.contains("cleared=0"), "feclearexcept: {}", stdout);
    assert!(stdout.contains("invalid=1"), "feraiseexcept: {}", stdout);
}

/// Verify fegetenv/fesetenv save and restore floating-point environment.
#[test]
fn fenv_save_restore_env() {
    let src = r#"
#include <stdio.h>
#include <fenv.h>
int main(void) {
    fenv_t env;
    fegetenv(&env);
    feraiseexcept(FE_OVERFLOW);
    int before = fetestexcept(FE_OVERFLOW);
    fesetenv(&env);
    int after = fetestexcept(FE_OVERFLOW);
    printf("before=%d after=%d\n", before != 0, after != 0);
    return 0;
}
"#;
    let dir = std::env::temp_dir();
    let src_path = dir.join(format!("dcc-fenv-save-{}.c", std::process::id()));
    let bin_path = dir.join(format!("dcc-fenv-save-{}", std::process::id()));
    std::fs::write(&src_path, src).expect("write fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-o"])
        .arg(&bin_path)
        .arg(&src_path)
        .output()
        .expect("compile fenv save/restore test");
    let _ = std::fs::remove_file(&src_path);
    assert!(
        output.status.success(),
        "fenv save/restore compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let run = Command::new(&bin_path).output().expect("run binary");
    let _ = std::fs::remove_file(&bin_path);
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains("before=1 after=0"), "fegetenv/fesetenv: {}", stdout);
}

// Nested function trampoline tests

/// Verify nested function address-taking compiles.
/// The trampoline mechanism allows nested functions to be used
/// as function pointers.
#[test]
fn nested_func_trampoline_compile() {
    let src = r#"
#include <stdio.h>
int main(void) {
    int x = 42;
    void nested(void) {
        printf("x=%d\n", x);
    }
    // 取嵌套函数地址应触发 trampoline 生成
    void (*fp)(void) = nested;
    fp();
    return 0;
}
"#;
    let dir = std::env::temp_dir();
    let src_path = dir.join(format!("dcc-tramp-{}.c", std::process::id()));
    let bin_path = dir.join(format!("dcc-tramp-{}", std::process::id()));
    std::fs::write(&src_path, src).expect("write fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-o"])
        .arg(&bin_path)
        .arg(&src_path)
        .output()
        .expect("compile trampoline test");
    let _ = std::fs::remove_file(&src_path);
    assert!(
        output.status.success(),
        "trampoline compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = std::fs::remove_file(&bin_path);
}

/// Verify nested function direct call with static chain works.
#[test]
fn nested_func_direct_call() {
    let src = r#"
#include <stdio.h>
int main(void) {
    int x = 10;
    int add_x(int y) {
        return x + y;
    }
    int result = add_x(32);
    printf("%d\n", result);
    return 0;
}
"#;
    let dir = std::env::temp_dir();
    let src_path = dir.join(format!("dcc-nested-direct-{}.c", std::process::id()));
    let bin_path = dir.join(format!("dcc-nested-direct-{}", std::process::id()));
    std::fs::write(&src_path, src).expect("write fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-o"])
        .arg(&bin_path)
        .arg(&src_path)
        .output()
        .expect("compile nested func test");
    let _ = std::fs::remove_file(&src_path);
    assert!(
        output.status.success(),
        "nested func compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let run = Command::new(&bin_path).output().expect("run binary");
    let _ = std::fs::remove_file(&bin_path);
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.trim() == "42", "expected 42, got: {}", stdout.trim());
}

// static local variable storage

/// static local 标量跨调用持久性
#[test]
fn static_local_scalar_persistence() {
    let source = r#"
int counter(void) { static int n; return ++n; }
int main(void) {
    if (counter() != 1) return 1;
    if (counter() != 2) return 2;
    if (counter() != 3) return 3;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("static-local-scalar", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "static_local_scalar should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// static local 未初始化数组 → .bss, 跨调用持久
#[test]
fn static_local_uninit_array() {
    let source = r#"
void f(int *p) { static int a[4]; a[0]++; *p = a[0]; }
int main(void) {
    int v;
    f(&v); if (v != 1) return 1;
    f(&v); if (v != 2) return 2;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("static-local-uninit-array", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "static_local_uninit_array should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// static local 常量初始化列表数组
#[test]
fn static_local_init_list_array() {
    let source = r#"
int sum(void) {
    static int a[4] = {1, 2, 3, 4};
    int s = 0;
    for (int i = 0; i < 4; i++) s += a[i];
    return s;
}
int main(void) {
    if (sum() != 10) return 1;
    if (sum() != 10) return 2;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("static-local-init-list", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "static_local_init_list should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// static local 字符串初始化数组
#[test]
fn static_local_string_init_array() {
    let source = r#"
const char *get(void) {
    static char s[8] = "abc";
    return s;
}
int main(void) {
    const char *p = get();
    if (p[0] != 'a' || p[1] != 'b' || p[2] != 'c' || p[3] != '\0')
        return 1;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("static-local-string-init", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "static_local_string_init should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// static local 在嵌套块 (if body) 中声明
#[test]
fn static_local_in_nested_block() {
    let source = r#"
int f(int x) {
    if (x > 0) {
        static int n;
        n += x;
        return n;
    }
    return 0;
}
int main(void) {
    if (f(1) != 1) return 1;
    if (f(2) != 3) return 2;
    if (f(3) != 6) return 3;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("static-local-nested-block", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "static_local_nested_block should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// static local 取地址跨调用一致性
#[test]
fn static_local_address_of() {
    let source = r#"
int *get_addr(void) { static int x = 42; return &x; }
int main(void) {
    int *p = get_addr();
    if (*p != 42) return 1;
    *p = 99;
    int *q = get_addr();
    if (*q != 99) return 2;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("static-local-addr", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "static_local_addr should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// 同名 static 分处两个块作用域: 每处引用必须解析到**自己那一份**。
///
/// 红法(旧编译器 rc=2): `static_local_map` 是全函数预扫描的「同名取最后一份」
/// 表, 位置无关 ⇒ 两处引用都落到后声明的那张表, 前一张成了无人引用的死数据。
/// 实测形态是 sqlite 的 `tclsqlite.c`(`trace3.test`): `DbObjCmd` 里 trace_v2 的
/// `TTYPE_strs` 被解析成 transaction 那张, `bad trace type "bad"` 的候选表全错,
/// 后续 `Tcl_GetIndexFromObj` 越界, 整套 fixture abort。
#[test]
fn static_local_same_name_in_sibling_blocks() {
    let source = r#"
int streq(const char *a, const char *b) {
    while (*a && *a == *b) { ++a; ++b; }
    return *a == *b;
}
const char *pick(int w, int i) {
    switch (w) {
    case 0: {
        static const char *TTYPE[] = { "statement", "profile", "row", "close", 0 };
        return TTYPE[i];
    }
    default: {
        static const char *TTYPE[] = { "deferred", "exclusive", "immediate", 0 };
        return TTYPE[i];
    }
    }
}
int counter(int w) {
    static int n = 100;
    switch (w) {
    case 0: { static int n = 1;  return ++n; }
    case 1: { static int n = 10; return ++n; }
    }
    return n;
}
int main(void) {
    if (!streq(pick(0, 1), "profile"))   return 1;
    if (!streq(pick(1, 1), "exclusive")) return 2;
    if (!streq(pick(0, 0), "statement")) return 3;
    if (!streq(pick(1, 2), "immediate")) return 4;
    if (counter(0) != 2)   return 5;
    if (counter(1) != 11)  return 6;
    if (counter(0) != 3)   return 7;
    if (counter(1) != 12)  return 8;
    if (counter(2) != 100) return 9;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("static-local-same-name", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "static_local_same_name should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// 同名 static 的**自引用初始化式**: 语句表达式宏展开两次, 每份的
/// `.list = LIST_HEAD_INIT(x.list)` 必须指向**自己**。
///
/// 红法(旧编译器 rc=2): static local 的初始化式在预注册期发射, 那时没有
/// 声明点绑定, 名字解析退到 `static_local_map.resolve()` 的「同名取最后一份」
/// ⇒ 第一份的 `list.next/prev` 指向第二份 ⇒ `list_empty()` 恒假。
/// 实测形态: 内核 `arch/x86/kernel/kgdb.c` 的 `kgdb_arch_init()` 里
/// `register_nmi_handler()` 展开两次 (NMI_LOCAL / NMI_UNKNOWN, 同名
/// `kgdb_nmi_handler_na`), 启动期 `__register_nmi_handler` 的
/// `WARN_ON_ONCE(!action->handler || !list_empty(&action->list))` 直接响。
#[test]
fn static_local_self_referential_init_in_statement_expr() {
    let source = r#"
struct lh { struct lh *next, *prev; };
struct act { struct lh list; const char *name; };
static int fail;
static struct act *saved;
int streq(const char *a, const char *b) {
    while (*a && *a == *b) { ++a; ++b; }
    return *a == *b;
}
void check(struct act *a, int t, const char *want) {
    if (a->list.next != &a->list) fail |= 1;
    if (a->list.prev != &a->list) fail |= 2;
    if (!streq(a->name, want)) fail |= 4;
    if (t == 0)
        saved = a;
    else if (a == saved)
        fail |= 8;
}
#define LIST_HEAD_INIT(name) { &(name), &(name) }
#define REGISTER(t, n) ({                                       \
    static struct act na = {                                    \
        .list = LIST_HEAD_INIT(na.list),                        \
        .name = (n),                                            \
    };                                                          \
    check(&na, (t), (n));                                       \
})
int main(void) {
    REGISTER(0, "local");
    REGISTER(1, "unknown");
    return fail;
}
"#;
    let (output, exe) = run_compile_and_run("static-local-self-ref-init", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "static_local_self_referential_init should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// 字符数组用字符串字面量初始化: 每一处**声明点**都必须复制字符**内容**。
///
/// 红法(旧编译器 rc=2): 块内声明走 `gen_aggregate_assign`, 那条路把 `Expr::String`
/// 求值成一个地址(.rodata 里的指针值)再按聚合体搬运 ⇒ 数组里装的是**指针的字节**。
/// 实测形态是 sqlite 的 `zipfile.c`(`zipfile.test`): `zipfileGetMode` 里
/// `char zTemplate[11]` 拿到 `'@'`(0x40) 而不是 `'-'`, 使 `-rw-r--r--` 解析失败。
#[test]
fn char_array_string_init_in_nested_blocks() {
    let source = r#"
int slen(const char *s) {
    int n = 0;
    while (s[n]) ++n;
    return n;
}
int main(void) {
    char top[11] = "-rwxrwxrwx"; /* 函数顶层 */
    if (top[0] != '-' || top[1] != 'r' || slen(top) != 10) return 1;
    {
        char blk[11] = "-rwxrwxrwx"; /* 嵌套块 */
        if (blk[1] != 'r' || slen(blk) != 10) return 2;
    }
    if (1) {
        char cond[5] = "abcd"; /* if 体 */
        if (cond[3] != 'd' || cond[4] != '\0') return 3;
    }
    for (int i = 0; i < 1; i++) {
        char loop[6] = "hello"; /* for 体 */
        if (loop[1] != 'e' || slen(loop) != 5) return 4;
    }
    {
        char exact[3] = "xyz"; /* 恰好放满, 不带 NUL */
        if (exact[0] != 'x' || exact[2] != 'z') return 5;
    }
    {
        char small[4] = "ab"; /* 小于 8 字节 */
        if (small[1] != 'b' || small[2] != 0 || small[3] != 0) return 6;
    }
    {
        const char *p = "ptr"; /* 指针初始化不受影响 */
        if (p[1] != 't' || p[3] != '\0') return 7;
    }
    {
        int v = ({ char se[4] = "sec"; se[2]; }); /* 语句表达式内 */
        if (v != 'c') return 8;
    }
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("char-array-string-init", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "char_array_string_init should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// 移位结果的宽度：`((unsigned long long)1) << i` 必须按 64 位记账。
///
/// SSA 的 `Operand::Int` 只记值不记类型，常量折叠把 `(Bitmask)1` 存成裸 `Int(1)` 之后，
/// 重建只按操作数量级推类型 ⇒ 结果被记成 `int` ⇒ codegen 发 32 位移位再符号扩展。
/// 实测旧实现在 `-O2`/`-O3` 下 i=31 得 0xffffffff80000000（该是 0x80000000）、
/// i>=32 得 0（该是 0x100000000 起），而 `-O0`/`-O1`/gcc 全对。
///
/// 真实受害者是上游 `sqlite3WhereGetMask()` 的 `return MASKBIT(i);`：游标号 >=33 时
/// maskSelf 记成 0，查询规划器因此把同一个游标开两遍、最后一个游标从未打开，生成的
/// 字节码在 OP_Column 读 [NULL+0x50] 段错误。所以这里把「循环里按位置返回 1<<i」
/// 与「移位结果再参与运算」两种形状都钉住，四个档位都跑。
#[test]
fn shift_of_cast_literal_keeps_64bit_width() {
    let source = r#"
typedef unsigned long long u64;
static int ix[40];

/* 与 sqlite3WhereGetMask() 同形状：循环里按位置返回 ((u64)1) << i */
static u64 get_mask(int iCursor) {
    int i;
    for( i = 1; i < 40; i++ ) {
        if( ix[i] == iCursor ) return ((u64)1) << i;
    }
    return 0;
}

/* 移位结果再参与运算（旧缺陷里同一族的第二个受害者） */
static u64 two_or(int n) { return (((u64)1) << n) | (((u64)1) << (n + 1)); }

int main(void) {
    int i;
    for( i = 0; i < 40; i++ ) ix[i] = i;
    for( i = 24; i < 40; i++ ) {
        u64 want = ((u64)1) << i;
        if( get_mask(i) != want ) return 1 + i;
        if( (((u64)1) << i) != want ) return 100 + i;
        if( two_or(i) != (want | (want << 1)) ) return 200 + i;
    }
    return 0;
}
"#;
    for lvl in 0..=3u8 {
        let flag = format!("-O{lvl}");
        let (output, exe) =
            run_compile_and_run_flags("shift-cast-literal-width", source, &[flag.as_str()]);
        assert!(
            output.status.success(),
            "-O{lvl} compile stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "-O{lvl}: 移位结果必须保持左操作数的宽度, got {rc}");
        let _ = fs::remove_file(exe);
    }
}

/// LICM 不得把「下标是循环体内每轮重算的局部量」的成员读外提出循环。
///
/// `stable_object_read` 只回答「根对象稳不稳定」，沿 `Index`/`Member` 往下走时不看
/// 下标。旧实现里 `aQ[iMid].iFirst` 这种「数组元素再取成员」在 `Expr::Member` 分支
/// 只查到「aQ 是文件级 const」就放行，于是 `int cMid = aQ[iMid].iFirst;` 被搬到
/// 循环之前 —— 那里 `iMid` 还没被赋过值，读的是未初始化栈槽。上游受害者是
/// `shell.c` 的 `sqlite3_qrf_wcwidth()`（151 项宽字符表的二分查找）：`-O2` 下拿野
/// 下标算地址，`qrf01-1.10` 的 `db format` 直接段错误。这里用同形状的小表逐值对比
/// 线性参照实现，四个档位都跑。
#[test]
fn licm_does_not_hoist_over_loop_variant_subscript() {
    let source = r#"
static const struct {
    unsigned char w;
    int iFirst;
} aQ[] = {
    {1, 0x0300}, {2, 0x034c}, {1, 0x0400}, {2, 0x1100},
    {1, 0x2000}, {2, 0x2e80}, {1, 0x303f}, {2, 0xff00},
};

/* 二分查这张表：循环体里每轮重算 iMid，再读 aQ[iMid].iFirst */
static int wcw(int c){
    int iFirst, iLast;
    if( c<0x300 ) return 1;
    iFirst = 0;
    iLast = (int)(sizeof(aQ)/sizeof(aQ[0])) - 1;
    while( iFirst<iLast-1 ){
        int iMid = (iFirst+iLast)/2;
        int cMid = aQ[iMid].iFirst;
        if( cMid<c ){
            iFirst = iMid;
        }else if( cMid>c ){
            iLast = iMid - 1;
        }else{
            return aQ[iMid].w;
        }
    }
    if( aQ[iLast].iFirst>c ) return aQ[iFirst].w;
    return aQ[iLast].w;
}

int main(void){
    int c;
    long sum = 0;
    int nbad = 0;
    for( c = 0x2ff; c < 0x10000; c++ ){
        int got = wcw(c);
        int want = 1, k;
        for( k = 0; k < (int)(sizeof(aQ)/sizeof(aQ[0])); k++ ){
            if( aQ[k].iFirst<=c ) want = aQ[k].w; else break;
        }
        sum += got;
        if( got != want ) nbad++;
    }
    if( nbad ) return 1;
    if( sum != 69492 ) return 2;   /* 与 gcc -O0/-O2 实测同值 */
    return 0;
}
"#;
    for lvl in 0..=3u8 {
        let flag = format!("-O{lvl}");
        let (output, exe) =
            run_compile_and_run_flags("licm-loop-variant-subscript", source, &[flag.as_str()]);
        assert!(
            output.status.success(),
            "-O{lvl} compile stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "-O{lvl}: 循环变下标的成员读不得被外提, got {rc}");
        let _ = fs::remove_file(exe);
    }
}

/// 同一个函数里被内联出**两张跳表**时，每张必须用自己的基址派发。
///
/// 旧缺陷：`function_inline` 复制函数体时保留 callee 的 `Span`，而 switch 跳表的合成
/// 标识符（`__swt_n*`）用的是该 switch 的 span ⇒ 同一个函数里出现「不同名、同位置」
/// 的两份 static 声明；`bind_static_local` 只按 `(line,col)` 定位声明，于是第二张表被
/// 绑到第一张的 mangled 名上 ⇒ 第二个 switch 拿表 0 的表项跳表 1 的臂体 —— 实测一个
/// `while(1)` 永不退出（SQLite `sqlite3VdbeDelete` 里倒着走 `Op` 数组的那个循环，
/// `-O2`/`-O3` 的 `walfault.test` 因此跑不完）。这里给循环加上限，错了就是值错而不是挂死。
#[test]
fn two_inlined_jump_tables_use_own_base() {
    let source = r#"
typedef struct Op { signed char t; void *p; } Op;
typedef struct Sub { struct Sub *next; Op *aOp; int nOp; } Sub;
typedef struct Vdbe { Sub *sub; Op *top; int nTop; } Vdbe;

static int hits, freed;

/* 体内 10 路 switch ⇒ dcc 会降成跳表（每张表一份） */
static void freeOne(int t, void *p) {
    switch (t) {
        case -16: hits += 101; break;
        case -15: hits += 102; break;
        case -14: hits += 103; break;
        case -13: hits += 104; break;
        case -12: hits += 105; break;
        case -11: hits += 106; break;
        case -10: hits += 107; break;
        case -9:  hits += 108; break;
        case -8:  hits += 109; break;
        case -7:  hits += 110; break;
        default:  hits += 1 + (p != 0); break;
    }
}

static void freeArr(void *db, Op *aOp, int nOp) {
    int guard = 64;
    if (aOp) {
        Op *pOp = &aOp[nOp - 1];
        while (1) {
            if (pOp->t <= -7 || pOp->t >= 0) freeOne(pOp->t, pOp->p);
            if (pOp == aOp) break;
            if (--guard < 0) break;   /* 错派发到另一张表时会跑飞，这里封顶成「值错」 */
            pOp--;
        }
        freed += 1000;
    }
    (void)db;
}

static void clearObj(void *db, Vdbe *p) {
    Sub *pSub;
    Sub *pNext;
    for (pSub = p->sub; pSub; pSub = pNext) {
        pNext = pSub->next;
        freeArr(db, pSub->aOp, pSub->nOp);
    }
    freeArr(db, p->top, p->nTop);
}

static void delObj(Vdbe *p) {
    void *db = p->top;
    clearObj(db, p);
    freed += 5;
}

int main(void) {
    static Op arr[3] = { { -16, 0 }, { 5, 0 }, { 2, (void *)1 } };
    static Sub sub1 = { 0, arr, 3 };
    static Sub sub0 = { &sub1, 0, 0 };
    static Vdbe obj = { &sub0, arr, 2 };
    delObj(&obj);
    /* sub1 倒着走：arr[2] t=2 → default +1+1=2；arr[1] t=5 → default +1+0=1；
       arr[0] t=-16 → 101 ⇒ hits=104, freed=1000
       再跑 top=arr,nTop=2：arr[1] t=5 → +1；arr[0] t=-16 → 101 ⇒ hits=206, freed=2000
       delObj 末尾 +5 ⇒ freed=2005 */
    if (hits != 206) return 1;
    if (freed != 2005) return 2;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("two-inlined-jumptables", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "两张被内联的跳表必须各自用自己的基址派发, got {rc}");
    let _ = fs::remove_file(exe);
}

/// 指针数组的二级/三级下标：`ap[i][j]` 必须先 load 出 `ap[i]` 这个指针，
/// 再按 j 解引用。
///
/// 旧实现里，当基座是**指针字段**（`p->pp[i][j]` / `s.pp[i][j]`）时，外层
/// 那一层解引用被「基址已是 PointerValue 就跳过」的守卫吞掉，发射成
/// `*(u32*)(pp + i*8 + j*4)` —— 读到的是指针数组自己的字节（堆指针的
/// 高低半）。SQLite `walFramePgno` 的 `apWiData[iHash][idx]` 正属此形状。
#[test]
fn nested_subscript_over_pointer_field() {
    let source = r#"
typedef unsigned int u32;

struct holder {
    u32 *rows[4];
    u32 **pp;
    u32 ***ppp;
    u32 plain[4][6];
    volatile u32 **vap;
};

static u32 store[4][6];
static u32 deep[2][3][4];

static u32 get_arrow(struct holder *h, int i, u32 j) { return h->pp[i][j]; }
static u32 get_arrow_const(struct holder *h, u32 j) { return h->pp[1][j]; }
static u32 get_arrow_inner_const(struct holder *h, int i) { return h->pp[i][2]; }
static u32 get_dot(struct holder *h, int i, u32 j) { return h->rows[i][j]; }
static u32 get_three(struct holder *h, int i, int j, u32 k) { return h->ppp[i][j][k]; }
static u32 get_plain(struct holder *h, int i, u32 j) { return h->plain[i][j]; }
/* volatile 指针的指针: SQLite walFramePgno 的原样形状 */
static u32 get_volatile(struct holder *h, int i, u32 j) { return h->vap[i][j]; }
static void set_arrow(struct holder *h, int i, u32 j, u32 v) { h->pp[i][j] = v; }
static u32 get_argv(char *const *argv, int n) { return (u32)argv[n][0]; }

/* sqlite3_auto_extension 的形状: 全局 struct 的点成员是「函数指针数组的指针」。
 * member 臂已经把指针字段包进 PointerValue, Index 臂不得再补一次 LOAD。 */
struct autoext {
    u32 nExt;
    void (**aExt)(void);
};
static struct autoext gAutoext;
static void (*gBuf[4])(void);
static int gHits;
static void bump(void) { gHits += 3; }
static void reg_ext(void (*fn)(void)) {
    gAutoext.aExt[gAutoext.nExt] = fn;
    gAutoext.nExt++;
}
static void fire_ext(void) {
    for (u32 i = 0; i < gAutoext.nExt; i++) gAutoext.aExt[i]();
}

int main(void) {
    struct holder h;
    static u32 *rowptrs[4];
    static u32 *midptrs[2][3];
    static u32 **topptrs[2];
    static volatile u32 *vrowptrs[4];
    for (int i = 0; i < 4; i++)
        for (int j = 0; j < 6; j++) store[i][j] = (u32)(100 * (i + 1) + j);
    for (int i = 0; i < 4; i++) { rowptrs[i] = store[i]; vrowptrs[i] = store[i]; }
    for (int i = 0; i < 2; i++)
        for (int j = 0; j < 3; j++) midptrs[i][j] = &deep[i][j][0];
    for (int i = 0; i < 2; i++) topptrs[i] = midptrs[i];
    h.pp = (u32 **)rowptrs;
    h.vap = (volatile u32 **)vrowptrs;
    h.ppp = (u32 ***)topptrs;
    for (int i = 0; i < 4; i++) h.rows[i] = store[i];

    for (int i = 0; i < 4; i++)
        for (u32 j = 0; j < 6; j++) {
            if (get_arrow(&h, i, j) != (u32)(100 * (i + 1) + j)) return 1;
            if (get_dot(&h, i, j) != (u32)(100 * (i + 1) + j)) return 2;
            if (get_volatile(&h, i, j) != (u32)(100 * (i + 1) + j)) return 3;
        }
    for (u32 j = 0; j < 6; j++)
        if (get_arrow_const(&h, j) != 200 + j) return 4;
    if (get_arrow_inner_const(&h, 3) != 402) return 5;
    for (int i = 0; i < 2; i++)
        for (int j = 0; j < 3; j++)
            for (u32 k = 0; k < 4; k++) {
                deep[i][j][k] = (u32)(1000 * (i + 1) + 100 * j + k);
                if (get_three(&h, i, j, k) != deep[i][j][k]) return 6;
            }
    for (int i = 0; i < 4; i++)
        for (u32 j = 0; j < 6; j++) {
            h.plain[i][j] = (u32)(7 * i + j); /* 纯二维数组: 不得多一次 load */
            if (get_plain(&h, i, j) != (u32)(7 * i + j)) return 7;
        }
    set_arrow(&h, 2, 3, 98765);
    if (store[2][3] != 98765) return 8;
    {
        static char words[3][4] = {{'a', 'b', 'c', 0}, {'d', 'e', 'f', 0}, {'g', 'h', 'i', 0}};
        char *av[3];
        for (int i = 0; i < 3; i++) av[i] = words[i];
        for (int i = 0; i < 3; i++)
            if (get_argv(av, i) != (u32)('a' + 3 * i)) return 9;
    }
    /* 点成员函数指针数组: 存 / 读 / 调用都只能解引用一次 */
    gAutoext.aExt = gBuf;
    gAutoext.nExt = 0;
    reg_ext(bump);
    reg_ext(bump);
    if (gAutoext.nExt != 2 || gBuf[0] != bump || gBuf[1] != bump) return 10;
    fire_ext();
    if (gHits != 6) return 11;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("nested-subscript-ptr-field", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "nested pointer subscript should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// static local 部分初始化数组 (尾部补零)
#[test]
fn static_local_partial_init_array() {
    let source = r#"
int f(void) {
    static int a[4] = {1};
    return a[0] + a[1] + a[2] + a[3];
}
int main(void) {
    if (f() != 1) return 1;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("static-local-partial-init", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "static_local_partial_init should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

// 数组下标寻址语义层测试矩阵

/// Layer 1: static local 数组与文件级全局数组同名
#[test]
fn semantic_layer_static_local_name_conflict() {
    let source = r#"
int x[8] = {100, 200, 300, 400, 500, 600, 700, 800};
int test_const(void) {
    static int x[4] = {10, 20, 30, 40};
    return x[0] + x[1] + x[2] + x[3];
}
int test_runtime(int i) {
    static int x[4] = {10, 20, 30, 40};
    return x[i];
}
int test_global(void) { return x[0] + x[7]; }
int main(void) {
    if (test_const() != 100) return 1;
    if (test_runtime(0) != 10) return 2;
    if (test_runtime(3) != 40) return 3;
    if (test_global() != 900) return 4;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("semantic-sl-conflict", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "static_local_name_conflict should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// Layer 2: 多维数组中间层衰减 a[i][j]
#[test]
fn semantic_layer_multidim_array() {
    let source = r#"
int a[3][4] = {
    {1, 2, 3, 4},
    {5, 6, 7, 8},
    {9, 10, 11, 12}
};
int main(void) {
    if (a[0][0] != 1) return 1;
    if (a[1][2] != 7) return 2;
    if (a[2][3] != 12) return 3;
    int i = 1, j = 3;
    if (a[i][j] != 8) return 4;
    /* 中间层衰减: a[i] 是 int[4], 衰减为 int* */
    int *p = a[1];
    if (p[2] != 7) return 5;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("semantic-multidim", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "multidim_array should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// Layer 2: VLA 运行时 stride
#[test]
fn semantic_layer_vla_runtime() {
    let source = r#"
int test_vla(int n) {
    int a[n];
    int i;
    for (i = 0; i < n; i++) a[i] = i * 10;
    return a[n - 1];
}
int main(void) {
    if (test_vla(5) != 40) return 1;
    if (test_vla(1) != 0) return 2;
    if (test_vla(10) != 90) return 3;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("semantic-vla", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "vla_runtime should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// Layer 3: &arr[i] (TakeAddress) vs arr[i] (LoadScalar)
#[test]
fn semantic_layer_addr_vs_load() {
    let source = r#"
int arr[5] = {10, 20, 30, 40, 50};
int main(void) {
    /* LoadScalar: 直接读取值 */
    int v = arr[2];
    if (v != 30) return 1;
    /* TakeAddress: 取元素地址, 再通过指针间接访问 */
    int *p = &arr[3];
    if (*p != 40) return 2;
    /* 通过指针修改 */
    *p = 99;
    if (arr[3] != 99) return 3;
    /* 地址算术 */
    int *q = &arr[0] + 4;
    if (*q != 50) return 4;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("semantic-addr-vs-load", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "addr_vs_load should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// Layer 3: 聚合元素数组 struct S s[4]; s[i]
#[test]
fn semantic_layer_aggregate_array() {
    let source = r#"
struct Point { int x; int y; };
struct Point pts[3] = {{1, 2}, {3, 4}, {5, 6}};
int main(void) {
    if (pts[0].x != 1) return 1;
    if (pts[1].y != 4) return 2;
    if (pts[2].x != 5) return 3;
    /* 运行时索引 */
    int i = 1;
    if (pts[i].x != 3) return 4;
    /* 聚合赋值 */
    struct Point p2 = {10, 20};
    pts[i] = p2;
    if (pts[1].x != 10) return 5;
    if (pts[1].y != 20) return 6;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("semantic-agg-array", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "aggregate_array should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// Layer 1+2: static local 数组取地址 + 运行时索引组合
#[test]
fn semantic_layer_static_local_addr_and_index() {
    let source = r#"
int x[4] = {100, 200, 300, 400};
int test(void) {
    static int x[4] = {1, 2, 3, 4};
    int *p = &x[1];
    int sum = *p + x[0];
    /* 通过指针访问 static local 数组 */
    p = &x[0];
    sum += p[3];
    return sum; /* 2 + 1 + 4 = 7 */
}
int test_global(void) {
    return x[0] + x[3]; /* 100 + 400 = 500 */
}
int main(void) {
    if (test() != 7) return 1;
    if (test_global() != 500) return 2;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("semantic-sl-addr-idx", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "static_local_addr_index should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// float support - float/double/long double ABI,
/// arithmetic, conversions, comparisons.
#[test]
#[cfg(unix)]
fn m2_5_float() {
    let src = include_str!("../fixtures/c/float.c");
    let (out, code) = run_host_link_and_run("m2-5-float", src);
    assert!(
        out.status.success(),
        "m2_5 compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "float checks failed (exit={code})");
}

/// 同标签 struct/union 指针重声明兼容: C11 6.2.5p22 同标签即同一类型.
/// 内核 include/linux/sched.h `extern struct pid *cad_pid;` (标签不完整)
/// + kernel/reboot.c 完整定义. 修复前 Ptr 包装后 E0007.
#[test]
fn tag_compat_redecl_compiles() {
    let source = include_str!("../fixtures/c/tag_compat_redecl.c");
    let (output, obj) = run_object_test("tag-compat-redecl", source);
    let _ = fs::remove_file(obj);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// 两个 `double` 形参必须分别落在 xmm0 / xmm1（而非共享一个寄存器或错
/// 位到 GP）。只比退出码时“两侧同错”仍可能抵消灭为 0，所以走 gcc 差分。
#[test]
#[cfg(unix)]
fn two_double_params_use_separate_xmm_regs() {
    let src = include_str!("../fixtures/c/double_args.c");
    let rc = run_gcc_cross_check("double-args", src);
    assert_eq!(rc, 0, "add2(1.5, 2.5) 必须得 4.0，否则夹具返回 1");
}

/// Linux 内核写法 `for (enum mod_mem_type (type) = 0; ...)`：带括号的
/// 声明符。解析错了会直接编译失败，而循环能否在第一次迭代命中
/// `MOD_INIT_TEXT` 才是语义部分 —— 夹具期望返回 1（命中即 return 1）。
#[test]
#[cfg(unix)]
fn enum_decl_with_parenthesized_declarator_matches_gcc() {
    let src = include_str!("../fixtures/c/enum.c");
    let rc = run_gcc_cross_check("enum-paren-decl", src);
    assert_eq!(rc, 1, "enum 具名循环变量应在第一次迭代命中 MOD_INIT_TEXT");
}

/// 括号化函数声明符 `R (f(params))` 与 `R (f)(params)` 等价，且参数表写在内层
/// 括号里时后面还要补一个 `)`。内核 `drivers/scsi/qla2xxx/qla_tmpl.c` 的
/// `typeof(...->call)(qla27xx_find_entry(uint type)) { ... }` 就是这个形状：
/// 不认这层括号时声明符被截断，报 E0003 “expected type, got RBrace”。
#[test]
#[cfg(unix)]
fn paren_decl_with_params_inside_parens_compiles_and_runs() {
    let (output, exe) = run_compile_and_run(
        "paren-decl-params-inside",
        "struct entry { int (*call)(unsigned type); };\n\
         static struct entry tbl;\n\
         static int inc(unsigned type) { return (int)type + 1; }\n\
         typeof(tbl.call) (find(unsigned type)) { return inc; }\n\
         int (plain(int a)) { return a - 1; }\n\
         int main(void) { return (find(41)(41) == 42 && plain(1) == 0) ? 0 : 1; }\n",
    );
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    let _ = fs::remove_file(exe);
    assert_eq!(rc, 0, "括号化函数声明符的形参/返回路径不对");
}

/// 函数原型/定义里的**形参名**不得污染文件作用域的同名符号。
///
/// 站点：AMD `dcn30_fpu.c` 的
///   `extern struct _vcs_dpi_ip_params_st dcn3_0_ip;`
///   `void patch_dcn30_soc_bounding_box(struct dc *, struct _vcs_dpi_soc_bounding_box_st *dcn3_0_ip);`
///   `struct _vcs_dpi_ip_params_st dcn3_0_ip = { ... };`
/// 旧实现把原型形参 `dcn3_0_ip` 插进 locals 并在离开函数时只按 key 保留，后续
/// 全局定义在 check_var_redecl 里先查到 locals 的参数类型（不同 struct 标签）
/// 而误报 E0007，初始化器 `{ .field = ... }` 也随之被当成语句块解析。
#[test]
#[cfg(unix)]
fn prototype_param_name_does_not_shadow_global_definition() {
    let (output, exe) = run_compile_and_run(
        "proto-param-shadow-global",
        "struct a { int x; };\n\
         struct b { int y; };\n\
         struct d;\n\
         extern struct a v;\n\
         void proto(struct d *dc, struct b *v);\n\
         int use(struct b *v) { return v->y; }\n\
         struct a v = { .x = 1 };\n\
         int main(void) { struct b bb = { 2 }; return (v.x == 1 && use(&bb) == 2) ? 0 : 1; }\n",
    );
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    let _ = fs::remove_file(exe);
    assert_eq!(rc, 0, "原型形参名污染了全局定义，或初始化器被误解析");
}

/// `R (*f(params))[N]`：返回「指向数组的指针」的函数定义。
///
/// 站点：`drivers/gpu/drm/vc4/vc4_hdmi.c` 的
///   `static const u16 (*vc5_hdmi_find_yuv_csc_coeffs(struct vc4_hdmi *, u32, bool))[4]`
/// 旧实现不识别参数表后的 `[N]`，报 E0001 并把函数体当成文件作用域代码
/// （switch 的 case 标签全部报 “expected type, got KwCase”）。
#[test]
#[cfg(unix)]
fn func_returning_pointer_to_array_definition() {
    let (output, exe) = run_compile_and_run(
        "func-ret-array-ptr",
        "static const unsigned short tbl[2][4] = {{1, 2, 3, 4}, {5, 6, 7, 8}};\n\
         static const unsigned short (*pick(int limited))[4]\n\
         {\n\
             switch (limited) {\n\
             case 1:\n\
                 return &tbl[1];\n\
             default:\n\
                 return &tbl[0];\n\
             }\n\
         }\n\
         int main(void) { return (*pick(1))[0] == 5 ? 0 : 1; }\n",
    );
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    let _ = fs::remove_file(exe);
    assert_eq!(rc, 0, "返回数组指针的函数的符号/调用不对");
}

/// `__attribute__((aligned(EXPR)))` 里的完整常量表达式求值：比较运算 +
/// `__builtin_constant_p()` / `__builtin_clzll()` / `__ilog2_*()`。
///
/// 站点：`drivers/net/wireless/intel/iwlwifi/mvm/mvm.h:715`
///   `} __aligned(roundup_pow_of_two(sizeof(struct sk_buff_head)))`
/// 旧 `parse_aligned_expr` 只认 `+ - << >>`，遇到 `==`/`<` 就提前返回，
/// 外层 `(` 未消费，属性尾部多出 `)` → 整头一片 E0003/E0004。
#[test]
#[cfg(unix)]
fn aligned_attribute_with_comparison_and_roundup_macro() {
    let (output, exe) = run_compile_and_run(
        "aligned-cmp-roundup",
        "struct big { char _pad[64]; };\n\
         static inline int __ilog2_u32(unsigned int n) { return 0; }\n\
         static inline int __ilog2_u64(unsigned long n) { return 0; }\n\
         unsigned long __roundup_pow_of_two(unsigned long n);\n\
         struct e1 { struct big b; } __attribute__((__aligned__((1 == 2 ? 8 : 16))));\n\
         struct e2 { struct big b; } __attribute__((__aligned__(\
             __builtin_constant_p(sizeof(struct big))\
                 ? (1UL << (__builtin_constant_p(sizeof(struct big) - 1)\
                     ? ((sizeof(struct big) - 1) < 2\
                         ? 0\n\
                         : 63 - __builtin_clzll(sizeof(struct big) - 1))\n\
                     : __ilog2_u64(sizeof(struct big) - 1)) + 1)\
                 : __roundup_pow_of_two(sizeof(struct big)))));\n\
         _Static_assert(_Alignof(struct e1) == 16, \"e1 align\");\n\
         _Static_assert(_Alignof(struct e2) == 64, \"e2 align\");\n\
         int main(void) { return 0; }\n",
    );
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    let _ = fs::remove_file(exe);
    assert_eq!(rc, 0, "aligned() 常量表达式求值不对");
}

/// GNU old-style-declaration：存储类可以出现在**typedef 名之后**。
/// 内核 `libeth/xdp.h` 的 LIBETH_XDP_DEFINE_START 用
/// `__diag_ignore(GCC, 8, "-Wold-style-declaration")` 豁免这个写法，宏展开为
/// `u32 static f(...)`；曾经 typedef 分支在消费名字后立即返回，声明符解析
/// 在 `static` 上报 E0004（idpf/xsk.c）。`bool static` 因为 bool 在基类型
/// 关键字路径里被先消费而幸存，而 `u32 static` 后紧跟另一条声明时必炸。
#[test]
#[cfg(unix)]
fn storage_class_after_typedef_return_type() {
    // C23 起 `bool` 是关键字、`typedef _Bool bool;` 被 gcc 直接拒 ⇒ 这一形只在
    // 它合法的档位跑（本站要测的是「存储类写在 typedef 名之后」的声明符路径）。
    let (output, exe) = run_compile_and_run_flags(
        "olds-style-static-after-typedef",
        "typedef _Bool bool;\n\
         typedef unsigned int u32;\n\
         struct b { int x; };\n\
         bool static f1(struct b *w) { return w->x; };\n\
         u32 static f2(struct b *w) { return 1; }\n\
         u32 extern f3(struct b *w);\n\
         u32 f3(struct b *w) { return 2; }\n\
         int main(void) { struct b w = {1};\n\
             return (int)(f1(&w) + f2(&w) + f3(&w)) - 4; }\n",
        &["-std=gnu17"],
    );
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    let _ = fs::remove_file(exe);
    assert_eq!(rc, 0, "typedef 名后的 storage class 语义不对");
}

/// 字段级 `aligned(N)` 必须真的改变偏移（不只是“能解析”）：夹具里
/// `_Static_assert` 钉住 8 个结构的大小，`test_field_aligned` 再在运行期检查
/// `&b.b % 4 == 0` 与 `&la.y % 16 == 0`。
///
/// 为何不走 gcc 差分：夹具中 `sizeof(struct packed_aligned) == 5` 记录的是 dcc
/// 当前的 packed/字段-aligned 交互语义，gcc 给 16（字段的 `aligned(8)` 压过结构体
/// 的 `packed`）—— 该差异已在夹具头部注释与本测试中显式登记，等待裁决；其余
/// 八个布局两侧完全一致。
#[test]
#[cfg(unix)]
fn field_level_aligned_attrs_take_effect_at_runtime() {
    let src = include_str!("../fixtures/c/field_aligned_attr.c");
    let (output, exe) = run_compile_and_run("field-aligned-attr", src);
    assert!(
        output.status.success(),
        "编译失败说明某个 _Static_assert 不成立: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "字段对齐运行期检查失败（1=&b.b 丌4对齐, 2=&la.y 丌16对齐）");
    let _ = fs::remove_file(exe);
}

/// `long double` 必须是 x87 扩展精度路径：夹具先卡 `sizeof(long double) == 16`，
/// 再逐项校加/减/乘/除与四比较。注意“1.0L + 1e-18L != 1.0L”这类真 80-bit 精度
/// 判据**故意没写** —— dcc 内部按 f64 表示长浮点，写了就是个红灯；本件只钉
/// ABI 尺寸与基本算术通路。
#[test]
#[cfg(unix)]
fn long_double_size_and_x87_arithmetic_match_gcc() {
    let src = include_str!("../fixtures/c/long_double_precision.c");
    let rc = run_gcc_cross_check("long-double-precision", src);
    assert_eq!(rc, 0, "long_double 逐项算术/比较失败（非 0 值即第几项错）");
}

/// 128-bit 向量（`vector_size(16)` 的 v4si/v4sf/v2df）的加/减/乘/除与位运算
/// 必须按元素展开到 XMM 打包指令。夹具把 12 个运算函数全写了但只跑其中两个，
/// 其余靠“能编译”钉住；运行期部分走 gcc 差分。
#[test]
#[cfg(unix)]
fn simd_vector_ops_on_128bit_match_gcc() {
    let src = include_str!("../fixtures/c/simd_vector_xmm.c");
    let rc = run_gcc_cross_check("simd-vector-xmm", src);
    assert_eq!(rc, 0, "v4si 加法或 v4sf 加法逐_lane_结果错（1=整型 2=浮点）");
}

/// `static` 局部数组与文件级全局数组**同名**时的寻址必须各自解析到正确的
/// 对象（`resolve_global_key` 的 mangle 路径）。比已有的内联用例
/// `semantic_layer_static_local_addr_and_index` 多钉三处：`static int *p` 这种
/// static 局部**指针**的间接访问、对 static 局部数组的**写**、以及多个函数各自
/// 声明同名 static 数组时的隔离。
#[test]
#[cfg(unix)]
fn static_local_arrays_shadow_file_scope_global() {
    let src = include_str!("../fixtures/c/static_local_arrays.c");
    let rc = run_gcc_cross_check("static-local-arrays", src);
    assert_eq!(rc, 0, "static 局部数组与全局同名解析错（非 0 即第几项错）");
}

/// `typedef int (fn_t)(int cpu);` 这种“带括号的函数类型名”作参数类型时，
/// 必须按 6.7.6.3 调整为函数指针并能**跳编译器**链接（内核 per-cpu 回调写法）。
/// 单 TU 测不出“两侧对参数类型的理解不一致”，所以用两个 TU 四方向对照：
/// provider 是夹具本体（只定义 `use`），consumer 把函数名当实参传。
#[test]
#[cfg(unix)]
fn typedef_function_type_param_adjusts_across_tu() {
    let provider = include_str!("../fixtures/c/typedef_fn.c");
    let consumer = "typedef int (fn_t)(int);\n\
                    int use(fn_t f);\n\
                    static int ident(int cpu) { return cpu + 7; }\n\
                    int main(void) { return use(ident); }\n";
    let rc = run_gcc_two_tu_cross_check("typedef-fn-param", provider, consumer);
    assert_eq!(rc, 7, "use(ident) 应返回 ident(0) == 7；参数类型未调成指针时根本不可链接");
}

/// 前向声明 + 同 TU 后续定义: dcc 不应为前向声明额外生成 UND 符号,
/// 避免与本 TU 内的定义在同名前缀下产生多个 .symtab 条目.
/// 复现 kernel `arch/x86/tools/relocs_32.c` 模式: relocs.h 声明 process_32,
/// relocs_32.c 经 relocs.c 包含定义 process_32. 之前会同时输出
/// `FUNC GLOBAL UND process_32` 与 `FUNC GLOBAL DEFAULT 1 process_32`,
/// 导致静态检查和外部链接失败.
#[test]
fn fwd_decl_same_tu_dedup() {
    let src = r#"
void helper(int);  // 前向声明 (本 TU 后面有定义)
static int local_static_helper(int);  // static 不影响, 但走同一路径
void helper(int x) {
    if (x > 0) {
        local_static_helper(x - 1);
    }
}
static int local_static_helper(int x) {
    return x + 1;
}
int main(void) {
    helper(5);
    return 0;
}
"#;
    let mut child = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-x", "c", "-o", "/tmp/fwd_decl.o", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn dcc");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(src.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "fwd_decl compile failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    // 用 readelf 检查 .symtab 不应同时有 UND 和已定义的 helper
    let readelf = Command::new("readelf")
        .args(["-s", "/tmp/fwd_decl.o"])
        .output()
        .expect("run readelf");
    let syms = String::from_utf8_lossy(&readelf.stdout);
    let helper_und = syms
        .lines()
        .filter(|l| l.contains("helper") && l.contains("UND"))
        .count();
    let helper_defined = syms
        .lines()
        .filter(|l| l.contains("helper") && l.contains("DEFAULT"))
        .count();
    assert_eq!(helper_und, 0, "fwd declaration should not emit UND sym; got:\n{syms}");
    assert!(
        helper_defined >= 1,
        "definition should emit at least one DEFAULT sym; got:\n{syms}"
    );
    let _ = fs::remove_file("/tmp/fwd_decl.o");
}

/// 指定初始化器 + asm inline（内核 GDT/jump_label 常见模式）
#[test]
fn gdt_designated_init_and_asm_inline_compiles() {
    let source = include_str!("../fixtures/c/designated.c");
    let (output, obj) = run_object_test("gdt-designated-init", source);
    let _ = fs::remove_file(obj);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// 16 字节 struct 传值 ABI: struct {double,double} 走 xmm0:xmm1,
/// struct {long,long} 走 rdi:rsi, SSE 类返回值经 xmm0:xmm1
#[test]
#[cfg(unix)]
fn m15_abi16_struct_passing() {
    let src = include_str!("../fixtures/c/abi16_struct.c");
    let (out, exe) = run_compile_and_run("m15-abi16-struct", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0);
    let _ = fs::remove_file(&exe);
}

/// `long double` **全局量**读/发射两侧的不得回退门（主体：x87 80-bit 数据布局与装载）。
///
/// 原缺陷（夹具头部注释与 `tests/fixtures/c_xfail/README.md` 存档的判据）：`long double`
/// 全局量的读侧按 f64 取低 8 字节 —— `movsd 0x2159(%rip),%xmm0  # <gh>`，把 80-bit 对象的
/// 尾数字节当 f64 位型，再 `fstpt` 拓宽 → 打印 `-nan`，夹具自证判据 `r` 停在 **14**
/// （缺 bit0），进程 **rc == 1**。
///
/// 该缺陷在当前树已修（实测 `r=15 want=15`、`rc=0`），故本件已从 `c_xfail/` 转正进
/// `c/`（先例：同一 README 里的 `flag_clobber_frame.c`），这里不能写成“断言 dcc
/// 失败”，而是钉住**修好后的具体值**：一旦读侧/发射侧回退到上面的 xfail 特征，
/// 以下每一处都会红：
/// 1. 发射侧: `.data` 里 `gh`/`ga` 是真 80-bit x87 extended 编码 —— 指数域
///    0x3fff/0x4000、显式整数位 (bit63) 置起、尾数 1.0/2.5/3.0, 且 16 字节槽内
///    10 字节之后是填充零; 符号尺寸 `gh` 16、`ga` 32 (每元素 16 字节 ABI 对齐);
/// 2. 读侧文本面: `<main>` 体内 **不得出现 `movsd`**, 且至少一条 `%rip` 相对
///    `fldt` (f64 读法一回来就命中);
/// 3. 读侧链接面 (需要 host `cc` + `objdump`, 缺失时真实短路, 不静默跳过 1/2):
///    反汇编里 `<gh>` 必须由 `fldt` 载入 —— 与 gcc 的 `fldt # <gh>` 同形;
/// 4. 行为面: 退出码 **0** 且 stdout 含 `r=15 want=15`、`gh=1.000000000000000000000000000`,
///    **不含 `-nan`** —— 即夹具自身编码的"四项全真"判据。
///
/// 注: 该件已由 xfail 转 XPASS 并转正到 `tests/fixtures/c/ld_global_read.c`；
/// `tests/fixtures/c_xfail/README.md` 已记一行迁移原因，`c_xfail/` 回到“只放
/// 已定位未修缺陷”的角色。
#[test]
#[cfg(unix)]
fn ld_global_read_long_double_uses_80bit_load_and_exact_data() {
    let dir = std::env::temp_dir().join(format!("dcc-ld-global-read-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    fs::write(dir.join("ld_global_read.c"), include_str!("../fixtures/c/ld_global_read.c"))
        .expect("write fixture");

    let obj_path = dir.join("ld_global_read.o");
    let compile = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .current_dir(&dir)
        .args(["-O0", "-c", "ld_global_read.c", "-o", "ld_global_read.o"])
        .output()
        .expect("run dcc");
    assert!(
        compile.status.success(),
        "long double 全局夹具必须编译成功: {}",
        String::from_utf8_lossy(&compile.stderr)
    );

    // 1) 发射侧: `.data` 里的真 80-bit extended 位型与 ABI 尺寸
    let obj = fs::read(&obj_path).expect("read object");
    assert_eq!(u16::from_le_bytes(obj[18..20].try_into().unwrap()), 62, "应为 x86-64 目标");

    let syms = elf64_syms(&obj);
    let locate = |want: &str| -> (u64, u64) {
        syms.iter()
            .find(|s| s.name == want)
            .map(|s| (s.value, s.size))
            .unwrap_or_else(|| {
                panic!(
                    "`.symtab` 应有全局量 {want}, 实际: {:?}",
                    syms.iter().map(|s| s.name.as_str()).collect::<Vec<_>>()
                )
            })
    };
    let (gh_off, gh_size) = locate("gh");
    let (ga_off, ga_size) = locate("ga");
    assert_eq!(gh_size, 16, "x86-64 SysV 上 long double 对象占 16 字节槽");
    assert_eq!(ga_size, 32, "ga[2] 每元素 16 字节");
    assert_eq!(gh_off % 16, 0, "gh 需 16 字节对齐");
    assert_eq!(ga_off % 16, 0, "ga 需 16 字节对齐");

    let data = elf64_section_data(&obj, ".data").expect("应产出 .data");
    // 80-bit x87 extended: 8 字节尾数 (含显式整数位 bit63) + 2 字节有符号指数
    let decode = |slot: &[u8], want_exp: u64, want_mant: u64, label: &str| {
        assert!(slot.len() >= 16, "{label}: .data 太短, 实际 {}", data.len());
        let mut mant = 0u64;
        for (i, &b) in slot[..8].iter().enumerate() {
            mant |= (b as u64) << (8 * i);
        }
        let exp = (slot[8] as u64) | ((slot[9] as u64) << 8);
        assert_eq!(exp, want_exp, "{label}: 指数域应为 {want_exp:#x}");
        assert_eq!(mant, want_mant, "{label}: 尾数域应为 {want_mant:#x}");
        assert_ne!(
            mant & (1u64 << 63),
            0,
            "{label}: 80-bit 有显式整数位, 与 f64 的隐含整数位不同 —— \
             若这里为 0 说明又被按 f64 写出"
        );
        assert_eq!(&slot[10..16], &[0u8; 6], "{label}: 10 字节有效长度之后应为填充零");
    };
    decode(&data[gh_off as usize..], 0x3fff, 1u64 << 63, "gh = 1.0L");
    decode(&data[ga_off as usize..], 0x4000, 0xa000_0000_0000_0000, "ga[0] = 2.5L");
    decode(&data[ga_off as usize + 16..], 0x4000, 0xc000_0000_0000_0000, "ga[1] = 3.0L");

    // 2) 读侧文本面 (无外部依赖): `<main>` 体内禁止 movsd
    let mut main_body = String::new();
    if tool_exists("objdump") {
        let dis = Command::new("objdump")
            .args(["-d", "--no-show-raw-insn"])
            .arg(&obj_path)
            .output()
            .expect("run objdump");
        assert!(
            dis.status.success(),
            "objdump -d 应成功: {}",
            String::from_utf8_lossy(&dis.stderr)
        );
        let text = String::from_utf8_lossy(&dis.stdout).into_owned();
        let mut inside = false;
        for line in text.lines() {
            let symbol_hdr =
                line.starts_with(|c: char| c.is_ascii_hexdigit()) && line.ends_with(">:");
            if symbol_hdr {
                if inside {
                    break;
                }
                inside = line.ends_with("<main>:");
                continue;
            }
            if inside {
                main_body.push_str(line);
                main_body.push('\n');
            }
        }
        assert!(!main_body.is_empty(), "objdump 应能切出 `<main>` 体, 反汇编全文: {text}");
        assert!(
            !main_body.contains("movsd"),
            "long double 读侧不得再用 f64 的 movsd (原 xfail 特征), `<main>` 体:\n{main_body}"
        );
        assert!(
            main_body.contains("fldt") && main_body.contains("%rip)"),
            "`<main>` 应通过 %rip 相对的 x87 80-bit fldt 读全局, 实际:\n{main_body}"
        );
    } else {
        eprintln!("skip: 无 objdump, 跳过反汇编面 (.data 侧已断言)");
    }

    // 3)+4) 链接后的精确值与 `<gh>` 载入指令
    if !tool_exists("cc") {
        eprintln!("skip: 无 host cc, 跳过链接/运行段 (前两段已断言)");
        let _ = fs::remove_dir_all(&dir);
        return;
    }
    let exe_path = dir.join("ld_global_read_bin");
    let link = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .current_dir(&dir)
        .args(["-O0", "ld_global_read.c", "-o", "ld_global_read_bin"])
        .output()
        .expect("link with dcc");
    assert!(
        link.status.success(),
        "链接 long double 全局夹具必须成功: {}",
        String::from_utf8_lossy(&link.stderr)
    );

    if tool_exists("objdump") {
        let dis = Command::new("objdump")
            .args(["-d"])
            .arg(&exe_path)
            .output()
            .expect("run objdump");
        assert!(
            dis.status.success(),
            "objdump -d 可执行文件应成功: {}",
            String::from_utf8_lossy(&dis.stderr)
        );
        let exe_text = String::from_utf8_lossy(&dis.stdout).into_owned();
        let gh_loads: Vec<&str> = exe_text.lines().filter(|l| l.contains("<gh>")).collect();
        assert!(!gh_loads.is_empty(), "链接产物反汇编应出现对 <gh> 的引用, 实际: {exe_text}");
        for line in &gh_loads {
            assert!(
                line.contains("fldt"),
                "读 <gh> 必须是 80-bit fldt (gcc 同形), 出现回退: {line}"
            );
        }
    }

    let run = Command::new(&exe_path)
        .current_dir(&dir)
        .output()
        .expect("run instrumented binary");
    let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
    assert_eq!(
        run.status.code(),
        Some(0),
        "四项判据全真才是 rc=0 (原 xfail 为 rc=1): stdout={stdout}"
    );
    assert!(stdout.contains("r=15 want=15"), "stdout 应含 `r=15 want=15`, 实际: {stdout}");
    assert!(
        stdout.contains("gh=1.000000000000000000000000000"),
        "全局 gh 应精确打印 1.0 (27 位小数), 实际: {stdout}"
    );
    assert!(
        !stdout.contains("-nan"),
        "不得再出现按 f64 误读 80-bit 造成的 -nan, 实际: {stdout}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn permissive_implicit_function_decl_warns_and_continues() {
    let src = "int main(void) { return missing_func(1); }\n";
    let path = std::env::temp_dir().join(format!("dcc-perm-func-{}.c", std::process::id()));
    fs::write(&path, src).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fpermissive", "-fsyntax-only"])
        .arg(&path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "permissive implicit function should not error: {stderr}"
    );
    assert!(stderr.contains("W1000"), "expected W1000: {stderr}");
    assert!(
        stderr.contains("implicit declaration of function ‘missing_func’"),
        "expected warning name: {stderr}"
    );
}

#[test]
fn permissive_unknown_typedef_warns() {
    let src = "unknown_t x = 0;\nint main(void) { return (int)x; }\n";
    // D1097: 文件名带**用例名** —— 同一测试二进制内所有用例的 `std::process::id()`
    // 相同, 原来两处 (`permissive_unknown_typedef_warns` 与
    // `permissive_does_not_downgrade_an_unknown_type`) 都写
    // `dcc-perm-{pid}.c` ⇒ 并行时**互相删对方刚写的文件** ⇒ 偶发
    // `cannot read /tmp/dcc-perm-….c: No such file or directory` (实测在一次全量
    // 跑里出现, 与被测代码无关)。
    let path =
        std::env::temp_dir().join(format!("dcc-perm-unknown-typedef-{}.c", std::process::id()));
    fs::write(&path, src).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fpermissive", "-fsyntax-only"])
        .arg(&path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    // 复钉（2026-11-07，机读两侧同量）：`-fpermissive` 不赦未知类型名 —— 宿主照旧硬错（«unknown type name ‘unknown_t’»）⇒ 本站同问。
    assert!(!output.status.success(), "unknown type name 该硬错: {stderr}");
    assert!(stderr.contains("E0009"), "expected E0009: {stderr}");
}

#[test]
fn unknown_variable_read_is_not_implicit_function_warning() {
    let output =
        run_syntax_test("unknown-variable-read", "int main(void) { return missing_variable; }\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    // 复钉（2026-11-07，机读两侧同量）：读一枚没声明的名字宿主交 «‘missing_variable’ undeclared (first use in this function)» 硬错
    // ⇒ 旧「按 int 兜底、只问一枚 warning」那一读已过时；仍不许走隐式函数那一族句子。
    assert!(
        !output.status.success(),
        "unknown variable read should error like gcc: {stderr}"
    );
    assert!(stderr.contains("E1156"), "expected E1156: {stderr}");
    assert!(
        !stderr.contains("W1000") && !stderr.contains("E0017"),
        "non-call identifier should not use implicit function diagnostics: {stderr}"
    );
}

/// #warning: 编译时输出警告, 不中断
#[test]
fn user_warning_does_not_break_compile() {
    let source = include_str!("../fixtures/c/user_diag.c");
    let output = run_syntax_test("user-warning", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// 深嵌套二元式必须落在**帧溅出槽**的 disp32 编码上，且解码必须干净。
///
/// 为什么钉这一条：表达式第 `depth` 层的溅出槽偏移是 `-(48 + depth*8)`，发射点按
/// `|off| < 128` 在 disp8 / disp32 两条编码之间分岔（`expr/binary.rs`、`expr/dispatch.rs`）。
/// 而 disp32 分支直接发 `slot_off.to_le_bytes()` —— **发射宽度由变量类型决定，不由数值决定**。
/// 早前把该算式收进 `abi/layout.rs::temp_slot_off()` 时把它从 `i32` 变成了 `i64`：
/// 数值一字不差，但 `to_le_bytes()` 从 4 字节变成 8 字节，disp32 后面多了 4 个 `0xff`，
/// 紧随其后的整条指令流被推偏（objdump 报 `(bad)`，执行到那里 SIGILL）。
///
/// 当时的两层判据都没抓到：三档产物哈希的语料里没有 `expr_depth >= 10` 的帧槽回退，
/// 而 `git diff` 逐行核对看到的是“恒等替换”。所以这里把两个方向都钉住：
/// 静态（解码必须无 `(bad)`）+ 动态（执行结果必须对）。表达式的深度下界取 12：
/// `depth>=10` 就会越过 disp8 边界，留两层余量。
#[test]
fn deep_right_nested_binops_stay_decodable_and_correct() {
    // 12 层右嵌套：g(1) + (g(2) + (... + (g(12) + 0)))，求值应为 78。
    let mut src = String::from("int g(int x) { return x; }\nint f(void) { return ");
    for i in 1..=12 {
        src.push_str(&format!("g({}) + (", i));
    }
    src.push('0');
    for _ in 1..=12 {
        src.push(')');
    }
    src.push_str(";\n}\nint main(void) { return f() - 78; }\n");

    // 静态：编成目标文件后反汇编不得出现不可解码字节。
    let (output, obj) = run_object_test_flags("deep-nested-binop", &src, &["-O0"]);
    assert!(output.status.success(), "编译失败：{}", String::from_utf8_lossy(&output.stderr));
    let dump = Command::new("objdump")
        .args(["-d", "--no-show-raw-insn"])
        .arg(&obj)
        .output()
        .expect("objdump");
    assert!(dump.status.success(), "objdump -d 失败");
    let text = String::from_utf8_lossy(&dump.stdout);
    assert!(
        !text.contains("(bad)"),
        "深嵌套表达式落在 disp32 编码上时字节流被写坏了（发射宽度应该永远是 4 字节）：\n{}",
        text.lines()
            .filter(|l| l.contains("bad"))
            .collect::<Vec<_>>()
            .join("\n")
    );

    // 动态：写坏编码必然 SIGILL（退出码 132），能跑对才是真的对。
    let (cout, exe) = run_compile_and_run("deep-nested-binop-run", &src);
    assert!(cout.status.success(), "编译失败：{}", String::from_utf8_lossy(&cout.stderr));
    let code = run_exe(&exe);
    let _ = fs::remove_file(exe);
    assert_eq!(code, 0, "深嵌套右结合加法链的求值结果错（期望 78）");
}

/// N5 + N9：嵌套函数捕获外层变量的两条通路，与 VLA 运行时尺寸的基址。
///
/// 四档逐个与 gcc 对照（`-O0` 是唯一能看见静态链那条轴的档位，`-O2/-O3` 则验证
/// 「含嵌套函数的函数不进 SSA」那道闸仍然生效）。修前实测同一份源在
/// `-O0/-O2` 都返回 1：`sizeof a` 是 0（`n` 没进 upvars）⇒ `d=14` 而不是 72，
/// `plain` 的 `sizeof c` 返回被 `c[2]=7` 踩掉的那个槽 ⇒ `p=14` 而不是 47。
#[test]
fn nested_vla_upvar_capture_matches_gcc_at_all_levels() {
    if !tool_exists("gcc") {
        return;
    }
    let src = include_str!("../fixtures/opt/nested_vla_upvar_capture.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            run_gcc_cross_check_opt("nested-vla-upvar", src, &[flag]),
            0,
            "{flag}: 嵌套函数里 VLA 声明维度/形参维度的外层引用没进 upvars，\
             或 VLA 元素访问的基址取的是元数据槽本身而非其内容"
        );
    }
}

/// N6：语句表达式「最后一个 item」带标签外壳时值不能丢，四档逐个与 gcc 对照。
///
/// 为什么必须四档都跑：`-O0/-O1` 走 AST 直发（残值是上一个操作数 ⇒ `a=5`），
/// `-O2/-O3` 走 SSA 往返（同一条分类守卫的另一份消费路径 ⇒ 残值成了垃圾数），
/// 只跑任一半都会让另一半回归。夹具里同时含「标号未被使用」与「`goto` 用到标号」
/// 两条反向对照：取值路径不能把标号漏发，也不能把它发两遍。
#[test]
fn stmt_expr_labeled_tail_matches_gcc_at_all_levels() {
    if !tool_exists("gcc") {
        return;
    }
    let src = include_str!("../fixtures/opt/stmt_expr_labeled_tail.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            run_gcc_cross_check_opt("stmt-expr-labeled-tail", src, &[flag]),
            0,
            "{flag}: 语句表达式尾部带标签外壳时值丢了（或标号漏发/重发）"
        );
    }
}

/// `T *(*f(P1))(P2)` 声明符：P1 是 f 自己的形参、P2 属于被指向的函数。
///
/// 四档逐个与 gcc 对照（同一份源在 -O0 走 AST 直发、-O2/-O3 走 SSA 往返；
/// 参数槽与家两条路都要对）。三种形状一起钉：双层参数表、双层多参数、
/// 以及只有一层参数表的旧形状（反向对照，改动不许弄坏它）。
#[test]
fn fnptr_returning_function_params_match_gcc_at_all_levels() {
    if !tool_exists("gcc") {
        return;
    }
    let src = include_str!("../fixtures/opt/fnptr_returning_fn_params.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            run_gcc_cross_check_opt("fnptr-returning-fn", src, &[flag]),
            0,
            "{flag}: 返回函数指针的函数把自己的形参丢了（参数没人接 / 发射期懒注册猜宽度）"
        );
    }
}

/// 帧内槽必须在**规划期**登记完（`var_offset` 的发射期兜底从此是异常，不是常规）。
///
/// 兜底路径只会按 `Type::Int` 猜一个槽，而且「发射期还会新增多少对象」无法预知，
/// 晚分配带的容量也就无从计算。现在 `plan_late_slot_budget` 把体内被引用的
/// 名字按表达式自带的类型全部登过，兜底改成 E1134 硬错误。
///
/// 注意分寸：夹具里那些形状在**旧**二进制上跑出来也是对的（Int 猜的槽恰好没被按错
/// 宽度读），所以它不是错值的回归钉，而是形状守卫：它钉的是「这些形状不得再走兜底」
/// （下面逐档断 stderr 里没有 E1134），以及四档与 gcc 同结果。
#[test]
fn frame_slots_are_planned_not_lazily_guessed() {
    if !tool_exists("gcc") {
        return;
    }
    let src = include_str!("../fixtures/opt/planned_frame_slots.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            run_gcc_cross_check_opt("planned-frame-slots", src, &[flag]),
            0,
            "{flag}: 帧内槽没在规划期登记，或发射期兜底把宽类型按 Int 存取"
        );
    }
    // 可执行的那条不变式：本夹具的每一种形状都不许再触到发射期兜底。
    // E1134 是 Error 级 ⇒ 触到就是编不过，所以退出码与 stderr 两样一起看。
    let (out, exe) = run_compile_and_run_flags("planned-frame-slots-obj", src, &["-O2"]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let _ = std::fs::remove_file(exe);
    assert!(out.status.success(), "-O2 应能编过: {stderr}");
    assert!(!stderr.contains("E1134"), "帧内槽兜底被触到（该名字没在规划期登记）: {stderr}");
}

// N13（本轮已修）：-O2/-O3 的整体结构体赋值曾把源对象的第二个成员写成垃圾
//
// 形状：SSA 重建把「把聚合值拷进目标」写成 `x + 0` 的 copy 形态，聚合拷贝的分支因此
// 把它当成「一个表达式」走通用路 —— 假定 `gen_expr` 后前 16 字节在 `rax:rdx`，而内存聚合
// 的求值给出的是地址、`%rdx` 是从未装载过的垃圾；临时区按 `dst_off - padded` 算，对
// `y = x` 恰好落在源对象自己身上 ⇒ 先把 `x.b` 覆盖成垃圾再拷贝。
// 修在 `emit/expr/aggregate.rs`：先剥掉那个 `+ 0`，右值是内存对象时直接取其地址当源。
//
// 这一节留在测试里而不是删掉，理由是本缺陷**在修前没有任何测试覆盖**（`OPT-DIFF 0`、
// 全语料绿同时存在一个错值），所以它同时是「这个形状现在有对拍」的凭据。

/// 整块聚合赋值后逐成员读；低档与高档都必须与 gcc 同值。
const AGG_COPY_PARITY_SRC: &str = r#"
struct S { long a, b; };
struct Big { long a,b,c,d,e,f,g,h; };
int main(void){
    struct S p = {1,2}; struct S q = p;
    struct Big x = {1,2,3,4,5,6,7,8}; struct Big y = x;
    return (int)((q.a + q.b) * 100 + (y.a+y.b+y.c+y.d+y.e+y.f+y.g+y.h));
}
"#;

#[test]
fn agg_copy_matches_gcc_at_all_levels() {
    // `run_gcc_cross_check_opt` 已经在内部断言了「两侧退出码相等 + 两侧 stdout 相等」，
    // 返回的是那个退出码；所以这里再钉住它等于算得出的期望值，就等于同时证了
    // 「gcc≡dcc」与「值真的是 336」。（不用 `assert_all_levels_match_gcc`：它要求程序
    // 返回 0，而本夹具把结果当退出码交出去。）
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            harness::run_gcc_cross_check_opt("agg-copy-parity", AGG_COPY_PARITY_SRC, &[flag]),
            80,
            "{flag}: 期望 (1+2)*100 + (1+…+8) = 336，而退出码按 256 取模 ⇒ 336 % 256 = 80"
        );
    }
}

/// 聚合拷贝与 varargs、6 参数调用混在一起时也不能错（N13 当初就是从这类混合形状里
/// 剥出来的；单独的结构体拷贝绿了不代表与参数装载共处时仍绿）。
#[test]
fn agg_copy_with_varargs_and_six_arg_calls_matches_gcc() {
    let src = r#"
#include <stdarg.h>
struct Big { long a,b,c,d,e,f,g,h; };
static long acc;
long va_sum(int n, ...) { va_list ap; va_start(ap, n); long s = 0; for (int i = 0; i < n; i++) s += va_arg(ap, long); va_end(ap); acc += s; return s; }
long six(long a, long b, long c, long d, long e, long f) { acc += a+b+c+d+e+f; return a*1+b*2+c*3+d*4+e*5+f*6; }
int main(void) {
    struct Big x = {1,2,3,4,5,6,7,8};
    long p = six(1,2,3,4,5,6);
    long q = va_sum(4, 10L, 20L, 30L, 40L);
    struct Big y = x;
    long r = y.a+y.b+y.c+y.d+y.e+y.f+y.g+y.h;
    long t = six(p, q, r, x.e, x.f, x.g);
    acc = p + q + r + t;
    return (int)(acc % 251);
}
"#;
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            harness::run_gcc_cross_check_opt("agg-copy-mixed", src, &[flag]),
            216,
            "{flag}: 聚合拷贝与 varargs/多参调用共存时必须与 gcc 同值（期望 216，实取自 gcc 实测）"
        );
    }
}

/// 数组基址上的 `->` 带字段真实类型（`gd.a->z` / `ga->z` / `dp->a->db`），逐档与 gcc 对照。
///
/// 守的是一个前端类型缺陷：`type_of_member`（`src/parser.rs`）在 `is_arrow` 时只展开
/// `Type::Ptr`，基址是**数组**时落进 `_ => int_t()` ⇒ `Member` 与外层 `Assign` 的 `ty`
/// 都是 `int`。字段偏移由另一份同构逻辑（codegen `member_target_ty`，它展开数组）算，
/// 所以布局是对的、类型是错的：64 位指针右值被按 `int` 左值归约成低 32 位符号扩展
/// （`reduce_assign_value_to_lvalue` 的 `(4, true) => movslq` 分支）。
///
/// 为什么判据建在运行期：这类错值在文本层没有任何特征（偏移、寄存器、指令条数都正常，
/// 只是多一条合法形状的 `movslq`），反汇编快照抓不到；而它是**每个档位**都错（错在 AST
/// 通道与 SSA 通道共用的类型字段上），所以四档逐个与 gcc 对拍是唯一站得住的 oracle。
/// 触发场景是真实的：sqlite3 shell `main` 里 `p->pAuxDb` 形态的存储被写坏，
/// `open_db` 随即 SIGSEGV（rax = 0xffffffffffffe999）。
///
/// 同一个夹具顺带守 SSA 通道里成员基址物化的两侧边界（`src/ssa/build.rs` 的
/// `member_base_is_ptr_operand`、`src/ssa/lower.rs` 的 `lower_lvalue`）：聚合基址必须
/// 地址化（否则成员写进 `rep movsq` 的帧副本），指针基址必须保持取值形态（否则字段偏移
/// 落在指针槽自己身上）。
#[test]
fn arrow_on_array_member_keeps_field_type_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "arrow-on-array-member",
        include_str!("../fixtures/c/arrow_on_array_member.c"),
        "数组基址上的 -> 把字段类型抹成 int，64 位指针存储被截成低 32 位符号扩展；\
         成员基址的箭头/取值形态判据同族（聚合基址丢写、指针基址读错地方）",
    );
}

// ==== 🔴 `D1034` 腿（gen_d1034.py 从机读尺生成，勿手抄）====
#[test]
fn d1034_transparent_union_attribute_matches_gcc_side_by_side() {
    let srcs: &[(&str, &str)] = &[
        (
            "T1",
            r##"typedef union { void *a; void *b; } __attribute__((transparent_union)) uu; void h(uu); int g(void *v){ h(v); return 0; }"##,
        ),
        (
            "T2",
            r##"typedef union { void *a; void *b; } uu; void h(uu); int g(void *v){ h(v); return 0; }"##,
        ),
        (
            "T3",
            r##"union { void *a; int i; } __attribute__((transparent_union)) tu; void h(tu); int g(int i){ h(i); return 0; }"##,
        ),
        (
            "T4",
            r##"typedef union { void *a; char *c; int i; } __attribute__((transparent_union)) uu3; void h(uu3); int g(void *v){ h(v); return 0; }"##,
        ),
        (
            "T5",
            r##"union U { void *a; void *b; }; typedef union U __attribute__((transparent_union)) uu; void h(uu); int g(void *v){ h(v); return 0; }"##,
        ),
        (
            "T6",
            r##"typedef union { void *a; long b; } __attribute__((transparent_union)) uu; void h(uu); int g(int *p){ h(p); return 0; }"##,
        ),
        (
            "T7",
            r##"typedef union { const void *a; void *b; } __attribute__((transparent_union)) uu; void h(uu); int g(void *v){ h(v); return 0; }"##,
        ),
        (
            "T8",
            r##"typedef union { void *a; int i; } __attribute__((transparent_union)) uu; void h(uu, uu); int g(void *v, int i){ h(v, i); return 0; }"##,
        ),
        (
            "T9",
            r##"typedef union { void *a; void *b; } uu_plain; typedef union { void *a; void *b; } __attribute__((transparent_union)) uu_trans; void h( uu_plain ); void k( uu_trans ); int g(void *v){ h(v); k(v); return 0; }"##,
        ),
        (
            "T10",
            r##"typedef union { void *p; } __attribute__((transparent_union)) uu1; void h(uu1); int g(void *v){ h(v); return 0; }"##,
        ),
        (
            "T11",
            r##"union U { void *a; void *b; }; typedef union U __attribute__((transparent_union)) uu; void h2(union U); int g(void *v){ h2(v); return 0; }"##,
        ),
        (
            "T12",
            r##"union U { void *a; void *b; }; typedef union U uu __attribute__((transparent_union)); void h2(union U); int g(void *v){ h2(v); return 0; }"##,
        ),
        (
            "T13",
            r##"union U { void *a; void *b; }; typedef union U __attribute__((transparent_union)) uu; void h(uu); int g(union U u){ h(u); return 0; }"##,
        ),
        (
            "T14",
            r##"union U { void *a; void *b; }; typedef union U __attribute__((transparent_union)) uu; typedef uu uu2; void h(uu2); int g(void *v){ h(v); return 0; }"##,
        ),
        (
            "T15",
            r##"union U { void *a; void *b; }; union U __attribute__((transparent_union)) x; void h2(union U); int g(void *v){ h2(v); return 0; }"##,
        ),
        (
            "T16",
            r##"union U { void *a; void *b; }; void h(__attribute__((transparent_union)) union U); int g(void *v){ h(v); return 0; }"##,
        ),
        (
            "T17",
            r##"__attribute__((transparent_union)) typedef union U { void *a; void *b; } uu; void h(uu); int g(void *v){ h(v); return 0; }"##,
        ),
        (
            "T18",
            r##"__attribute__((transparent_union)) typedef union U { void *a; void *b; } uu; void h2(union U); int g(void *v){ h2(v); return 0; }"##,
        ),
        (
            "T19",
            r##"union __attribute__((transparent_union)) U { void *a; void *b; }; void h2(union U); int g(void *v){ h2(v); return 0; }"##,
        ),
        (
            "T20",
            r##"union U { void *a; void *b; }; union __attribute__((transparent_union)) U; void h2(union U); int g(void *v){ h2(v); return 0; }"##,
        ),
    ];
    let cells: &[(&str, &str, i32, bool, usize, &str)] = &[
        ("T1", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("T1", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("T1", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("T1", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("T2", "-std=gnu23", 1i32, false, 1usize, "⚪ `D1030`（typedef 的类型拼法不带 {aka} ⇒ 伴句该打 ‘uu’、本站打 ‘union ’）"),
        ("T2", "-std=c11", 1i32, false, 1usize, "⚪ `D1030`（typedef 的类型拼法不带 {aka} ⇒ 伴句该打 ‘uu’、本站打 ‘union ’）"),
        ("T2", "-std=c99", 1i32, false, 1usize, "⚪ `D1030`（typedef 的类型拼法不带 {aka} ⇒ 伴句该打 ‘uu’、本站打 ‘union ’）"),
        ("T2", "-std=gnu89", 1i32, false, 1usize, "⚪ `D1030`（typedef 的类型拼法不带 {aka} ⇒ 伴句该打 ‘uu’、本站打 ‘union ’）"),
        ("T3", "-std=gnu23", 1i32, false, 1usize, "⚪ `D1045`（«parameter names (without types)» 的落点：宿主指形参名、本站指本行第 1 列；种类另按 🟢 `D954` 的档位线：`gnu89` 是 warning）"),
        ("T3", "-std=c11", 1i32, false, 1usize, "⚪ `D1045`（«parameter names (without types)» 的落点：宿主指形参名、本站指本行第 1 列；种类另按 🟢 `D954` 的档位线：`gnu89` 是 warning）"),
        ("T3", "-std=c99", 1i32, false, 1usize, "⚪ `D1045`（«parameter names (without types)» 的落点：宿主指形参名、本站指本行第 1 列；种类另按 🟢 `D954` 的档位线：`gnu89` 是 warning）"),
        ("T3", "-std=gnu89", 0i32, true, 1usize, "⚪ `D1045`（«parameter names (without types)» 的落点：宿主指形参名、本站指本行第 1 列；种类另按 🟢 `D954` 的档位线：`gnu89` 是 warning）"),
        ("T4", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("T4", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("T4", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("T4", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("T5", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("T5", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("T5", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("T5", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("T6", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("T6", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("T6", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("T6", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("T7", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("T7", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("T7", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("T7", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("T8", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("T8", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("T8", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("T8", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("T9", "-std=gnu23", 1i32, false, 1usize, "⚪ `D1030`（同上：伴句该打 ‘uu_plain’）"),
        ("T9", "-std=c11", 1i32, false, 1usize, "⚪ `D1030`（同上：伴句该打 ‘uu_plain’）"),
        ("T9", "-std=c99", 1i32, false, 1usize, "⚪ `D1030`（同上：伴句该打 ‘uu_plain’）"),
        ("T9", "-std=gnu89", 1i32, false, 1usize, "⚪ `D1030`（同上：伴句该打 ‘uu_plain’）"),
        ("T10", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("T10", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("T10", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("T10", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("T11", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("T11", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("T11", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("T11", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("T12", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("T12", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("T12", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("T12", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("T13", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("T13", "-std=c11", 0i32, true, 0usize, "⚪ `D1044`（C23 才把 attributed variant 折进 tag 类型的等价类 ⇒ c11/c99/gnu89 宿主硬错、本站四档都放行 = 假收；修前既存、与本户那一问无关）"),
        ("T13", "-std=c99", 0i32, true, 0usize, "⚪ `D1044`（C23 才把 attributed variant 折进 tag 类型的等价类 ⇒ c11/c99/gnu89 宿主硬错、本站四档都放行 = 假收；修前既存、与本户那一问无关）"),
        ("T13", "-std=gnu89", 0i32, true, 0usize, "⚪ `D1044`（C23 才把 attributed variant 折进 tag 类型的等价类 ⇒ c11/c99/gnu89 宿主硬错、本站四档都放行 = 假收；修前既存、与本户那一问无关）"),
        ("T14", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("T14", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("T14", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("T14", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("T15", "-std=gnu23", 1i32, false, 1usize, "⚪ `D1043`（«‘transparent_union’ attribute ignored» 那枚 -Wattributes 警告没交）"),
        ("T15", "-std=c11", 1i32, false, 1usize, "⚪ `D1043`（«‘transparent_union’ attribute ignored» 那枚 -Wattributes 警告没交）"),
        ("T15", "-std=c99", 1i32, false, 1usize, "⚪ `D1043`（«‘transparent_union’ attribute ignored» 那枚 -Wattributes 警告没交）"),
        ("T15", "-std=gnu89", 1i32, false, 1usize, "⚪ `D1043`（«‘transparent_union’ attribute ignored» 那枚 -Wattributes 警告没交）"),
        ("T16", "-std=gnu23", 1i32, false, 1usize, "⚪ `D1043`（同上一枚警告）+ ⚪ `D1030`（伴句落点：宿主指形参声明 1:74、本站落回实参 1:39）"),
        ("T16", "-std=c11", 1i32, false, 1usize, "⚪ `D1043`（同上一枚警告）+ ⚪ `D1030`（伴句落点：宿主指形参声明 1:74、本站落回实参 1:39）"),
        ("T16", "-std=c99", 1i32, false, 1usize, "⚪ `D1043`（同上一枚警告）+ ⚪ `D1030`（伴句落点：宿主指形参声明 1:74、本站落回实参 1:39）"),
        ("T16", "-std=gnu89", 1i32, false, 1usize, "⚪ `D1043`（同上一枚警告）+ ⚪ `D1030`（伴句落点：宿主指形参声明 1:74、本站落回实参 1:39）"),
        ("T17", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("T17", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("T17", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("T17", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("T18", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("T18", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("T18", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("T18", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("T19", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("T19", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("T19", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("T19", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("T20", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("T20", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("T20", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("T20", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
    ];
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src_of = |tag: &str| -> &'static str {
        srcs.iter()
            .find(|(t, _)| *t == tag)
            .map(|(_, s)| *s)
            .expect("形不在尺上")
    };
    for (tag, std_, rc, obj, n, owner) in cells.iter() {
        let csrc = dir.join(format!("dcc-d1034-{tag}-{std_}-{pid}.c"));
        fs::write(&csrc, format!("{}\n", src_of(tag))).expect("写源");
        let dobj = dir.join(format!("dcc-d1034-{tag}-{std_}-{pid}.o"));
        let _ = fs::remove_file(&dobj);
        let d = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std_, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(
            d.status.code().unwrap_or(-1),
            *rc,
            "D1034 {tag} {std_}: rc 与钉值不同（户主 {owner}）"
        );
        assert_eq!(dobj.exists(), *obj, "D1034 {tag} {std_}: 产物与钉值不同（户主 {owner}）");
        assert_eq!(dn, *n, "D1034 {tag} {std_}: 句数与钉值不同（户主 {owner}）");
        let _ = fs::remove_file(&csrc);
        let _ = fs::remove_file(&dobj);
    }
    assert_eq!(cells.len(), 20 * 4, "格子数不符 ⇒ 有形没读数");
}

#[test]
fn stmt_expr_trailing_call_is_refused_like_the_host_gcc() {
    let source = include_str!("../fixtures/c/stmt_call.c");
    // 2026-11-08 改钉：与 `stmt_expr_trailing_call_compiles` 共用同一个 stem 会让两个并行
    // 测试互删临时 `.c`/`.o`（`dcc: cannot read … No such file or directory` 假红）⇒ 这里换独一名。
    let (output, obj) = run_object_test("stmt-expr-call-d851", source);
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let made = std::path::Path::new(&obj).exists();
    let _ = fs::remove_file(&obj);
    assert!(
        !output.status.success(),
        "D851: 指向函数指针的指针不可调用，gcc 三档都拒，本站不许收: {stderr}"
    );
    assert!(
        stderr.contains("called object is not a function or function pointer"),
        "D851: 应为 gcc 那一句 `called object …`: {stderr}"
    );
    assert!(!made, "D851: 拒了还不许落产物: {stderr}");
}

#[test]
fn stmt_expr_returning_a_function_pointer_is_still_callable() {
    for (tag, source) in [
        (
            "d851-se-val",
            "typedef void (*fn_t)(void);\nextern fn_t __SCT__might_resched;\n\
             void might_resched(void) { ({ __SCT__might_resched; })(); }\n",
        ),
        (
            "d851-se-copy",
            "typedef void (*fn_t)(void);\nvoid real(void){}\nfn_t get(void){ return real; }\n\
             int main(void){ ({ fn_t f = get(); f; })(); return 0; }\n",
        ),
    ] {
        let (output, obj) = run_object_test(tag, source);
        let _ = fs::remove_file(obj);
        assert!(
            output.status.success(),
            "D851 过拒: {tag} 应两侧同收: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn gnu89_implicit_function_decl_is_silent_like_the_host_gcc() {
    let src = "int main(void) { return missing_func(1); }\n";
    // 与 `gnu89_implicit_function_decl_warns_and_continues` 同一份源码，但临时
    // 文件名必须**各自唯一**：两个测试并行跑时共用 `dcc-gnu89-func-<pid>.c`，
    // 先结束的那个 `remove_file` 会让另一个报 "cannot read ... No such file"。
    let path = std::env::temp_dir().join(format!("dcc-gnu89-func-silent-{}.c", std::process::id()));
    fs::write(&path, src).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=gnu89", "-fsyntax-only"])
        .arg(&path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    // 🔴 `D805` 按实测改钉：`-std=gnu89` 里隐式函数声明是**语言本身允许**的，gcc 15.3.0 一句不交
    // 且 `rc=0`（同 `c89`/`iso9899:1990`，`.work_tmp/st_d805/g89.log`）⇒ 从前本站在这一档多交一枚
    // `W1000`（同侧多一句，不是红线）。C99 起那一支由 `implicit_function_decl_is_error_by_default`
    // 与 `d805_implicit_function_declaration_matches_the_host_gcc` 钉住。
    assert!(
        output.status.success()
            && !stderr.contains("E0017")
            && !stderr.contains("W1000")
            && !stderr.contains("implicit declaration"),
        "D805: `-std=gnu89` 那一档 gcc 一句不交 ⇒ {stderr}"
    );
}

#[test]
#[cfg(unix)]
fn d668_restrict_on_pointer_specifier_runs() {
    let src = include_str!("../fixtures/c/d668_restrict_lands_on_the_specifier.c");
    let rc = run_gcc_cross_check("d668-restrict-specifier", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d676_block_scope_qualifier_start_declares() {
    let src = include_str!("../fixtures/c/d676_block_scope_qualifier_start_declares.c");
    let rc = run_gcc_cross_check("d676-block-qual-start", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d677_declaration_without_declarator_is_useless() {
    let src = include_str!("../fixtures/c/d677_declaration_without_declarator_is_useless.c");
    let rc = run_gcc_cross_check("d677-empty-decl", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d678_storage_class_only_empty_declaration_runs() {
    let src = include_str!("../fixtures/c/d678_storage_class_only_empty_declaration.c");
    let rc = run_gcc_cross_check("d678-storage-only-empty", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d680_storage_class_sites_accept_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d680_storage_class_sites_accept_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d680-storage-class-sites", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d679_storage_class_combo_accepts_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d679_storage_class_combo_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d679-storage-class-combo", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d685_incomplete_field_accepts_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d685_incomplete_field_accepts_only_what_gcc_allows.c");
    let feature = "-DDCC_TEST_GCC15_FLEXIBLE_ARRAY_MEMBERS";

    assert_eq!(run_gcc_cross_check("d685-incomplete-field", src), 0);

    let (full, exe) = run_compile_and_run_flags("d685-incomplete-field-full", src, &[feature]);
    assert!(
        full.status.success(),
        "d685 full fixture: dcc 应能编译: {}",
        String::from_utf8_lossy(&full.stderr)
    );
    let (code, stdout, stderr) = run_exe_bounded(&exe);
    assert_eq!(code, 0, "d685 full fixture 运行失败: {}", String::from_utf8_lossy(&stderr));
    assert_eq!(
        String::from_utf8_lossy(&stdout),
        "(ptr 41) (parr 3) (list 7) (empty 0) (byvalue 41) (anon 11) (flex 8) (fwdonly 0) (mix 8) (typedef 3)\n"
    );
    fs::remove_file(exe).ok();

    if gcc_source_compiles("gcc", src, &["-std=gnu23", feature]) {
        assert_eq!(
            run_gcc_cross_check_both_opts(
                "d685-incomplete-field-full",
                src,
                &[feature],
                &[feature],
            ),
            0
        );
    }
}

#[test]
#[cfg(unix)]
fn d690_empty_enum_accepts_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d690_empty_enum_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d690-empty-enum", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d693_flexible_array_accepts_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d693_flexible_array_accepts_only_what_gcc_allows.c");
    let feature = "-DDCC_TEST_GCC15_FLEXIBLE_ARRAY_MEMBERS";

    assert_eq!(run_gcc_cross_check("d693-flexible-array", src), 0);

    let (full, exe) = run_compile_and_run_flags("d693-flexible-array-full", src, &[feature]);
    assert!(
        full.status.success(),
        "d693 full fixture: dcc 应能编译: {}",
        String::from_utf8_lossy(&full.stderr)
    );
    let (code, stdout, stderr) = run_exe_bounded(&exe);
    assert_eq!(code, 0, "d693 full fixture 运行失败: {}", String::from_utf8_lossy(&stderr));
    assert_eq!(
        String::from_utf8_lossy(&stdout),
        "(fe 40) (zl 7) (uf 5) (to 9) (zx 3) (inner 6) (se 11) (last 13)\n"
    );
    fs::remove_file(exe).ok();

    if gcc_source_compiles("gcc", src, &["-std=gnu23", feature]) {
        assert_eq!(
            run_gcc_cross_check_both_opts("d693-flexible-array-full", src, &[feature], &[feature],),
            0
        );
    }
}

#[test]
#[cfg(unix)]
fn d691_bit_field_accepts_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d691_bit_field_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d691-bit-field", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d700_incomplete_enum_bit_field_accepts_only_what_gcc_allows() {
    let src =
        include_str!("../fixtures/c/d700_incomplete_enum_bit_field_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d700-incomplete-enum-bit-field", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d702_atomic_after_base_type_accepts_only_what_gcc_allows() {
    let src =
        include_str!("../fixtures/c/d702_atomic_after_base_type_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d702-atomic-after-base-type", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d706_bit_field_array_element_accepts_only_what_gcc_allows() {
    let src =
        include_str!("../fixtures/c/d706_bit_field_array_element_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d706-bit-field-array-element", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d694_field_declared_as_function_accepts_only_what_gcc_allows() {
    let src = include_str!(
        "../fixtures/c/d694_field_declared_as_function_accepts_only_what_gcc_allows.c"
    );
    let rc = run_gcc_cross_check("d694-field-declared-as-function", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d710_void_object_declarator_accepts_only_what_gcc_allows() {
    let src =
        include_str!("../fixtures/c/d710_void_object_declarator_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d710-void-object-declarator", src);
    assert_eq!(rc, 0);
}

#[test]
fn d711_duplicate_member_accepts_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d711_duplicate_member_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d711-duplicate-member", src);
    assert_eq!(rc, 0);
}

#[test]
fn d712_void_object_storage_accepts_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d712_void_object_storage_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d712-void-object-storage", src);
    assert_eq!(rc, 0);
}

#[test]
fn d692_incomplete_class_storage_accepts_only_what_gcc_allows() {
    let src =
        include_str!("../fixtures/c/d692_incomplete_class_storage_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d692-incomplete-class-storage", src);
    assert_eq!(rc, 0);
}

#[test]
fn d709_member_declarators_accept_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d709_member_declarators_accept_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d709-member-declarators", src);
    assert_eq!(rc, 0);
}

#[test]
fn d688_file_scope_auto_accepts_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d688_file_scope_auto_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d688-file-scope-auto", src);
    assert_eq!(rc, 0);
}

#[test]
fn d718_deduced_auto_accepts_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d718_deduced_auto_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d718-deduced-auto", src);
    assert_eq!(rc, 0);
}

#[test]
fn d725_deduced_brace_init_rejects_only_the_deduced_seat() {
    let src = include_str!("../fixtures/c/d725_deduced_brace_init_rejects_only_the_deduced_seat.c");
    let rc = run_gcc_cross_check("d725-deduced-brace-init", src);
    assert_eq!(rc, 0);
}

#[test]
fn d735_pointer_init_from_array_compound_literal_relocates() {
    let src =
        include_str!("../fixtures/c/d735_pointer_init_from_array_compound_literal_relocates.c");
    let rc = run_gcc_cross_check("d735-pointer-decay-init", src);
    assert_eq!(rc, 0);
}

#[test]
fn d730_compound_literal_whole_initializer_folds_like_gcc() {
    let src =
        include_str!("../fixtures/c/d730_compound_literal_whole_initializer_folds_like_gcc.c");
    let rc = run_gcc_cross_check("d730-compound-literal-init", src);
    assert_eq!(rc, 0);
}

#[test]
fn d739_string_literal_spreads_into_the_char_array_it_builds() {
    let src = include_str!("../fixtures/c/d739_string_literal_spreads_into_char_array.c");
    let rc = run_gcc_cross_check("d739-string-spread-char-array", src);
    assert_eq!(rc, 0);
}

#[test]
fn d738_file_scope_compound_literal_anon_object_is_writable() {
    let src = include_str!("../fixtures/c/d738_file_scope_compound_literal_is_writable.c");
    let rc = run_gcc_cross_check("d738-writable-compound-literal", src);
    assert_eq!(rc, 0);
}

#[test]
fn d743_array_rows_decay_in_static_initializers() {
    let src = include_str!("../fixtures/c/d743_array_decay_in_static_initializers.c");
    let rc = run_gcc_cross_check("d743-array-decay-static-init", src);
    assert_eq!(rc, 0);
}

#[test]
fn d734_forms_gcc_accepts_are_not_over_refused() {
    let src = include_str!("../fixtures/c/d734_accepted_compound_literal_forms.c");
    let rc = run_gcc_cross_check("d734-accepted-compound-literal-forms", src);
    assert_eq!(rc, 0);
}

#[test]
fn d744_block_scope_braced_groups_still_run() {
    let src = include_str!("../fixtures/c/d744_block_scope_braced_group_forms.c");
    let rc = run_gcc_cross_check("d744-block-scope-braced-group-forms", src);
    assert_eq!(rc, 0);
}

#[test]
fn d745_member_access_forms_still_run() {
    let src = include_str!("../fixtures/c/d745_member_access_forms.c");
    let rc = run_gcc_cross_check("d745-member-access-forms", src);
    assert_eq!(rc, 0);
}

#[test]
fn d748_comma_forms_gcc_accepts_still_run() {
    let src = include_str!("../fixtures/c/d748_comma_forms_gcc_accepts.c");
    let rc = run_gcc_cross_check("d748-comma-forms-gcc-accepts", src);
    assert_eq!(rc, 0);
}

#[test]
fn d753_arrow_member_forms_still_run() {
    let src = include_str!("../fixtures/c/d753_arrow_member_forms.c");
    let rc = run_gcc_cross_check("d753-arrow-member-forms", src);
    assert_eq!(rc, 0);
}

#[test]
fn d756_block_scope_comma_bounds_still_run() {
    let src = include_str!("../fixtures/c/d756_block_scope_comma_bounds.c");
    let rc = run_gcc_cross_check("d756-block-scope-comma-bounds", src);
    assert_eq!(rc, 0);
}

#[test]
fn d763_alignas_accepted_forms_still_run() {
    let src = include_str!("../fixtures/c/d763_alignas_forms.c");
    let rc = run_gcc_cross_check("d763-alignas-forms", src);
    assert_eq!(rc, 0);
}

#[test]
fn d752_excess_element_comma_still_runs() {
    let src = include_str!("../fixtures/c/d752_excess_element_comma_still_runs.c");
    let rc = run_gcc_cross_check("d752-excess-element-comma-still-runs", src);
    assert_eq!(rc, 0);
}

#[test]
fn d764_block_alignas_forms_still_run() {
    let src = include_str!("../fixtures/c/d764_block_alignas_forms.c");
    let rc = run_gcc_cross_check("d764-block-alignas-forms", src);
    assert_eq!(rc, 0);
}

#[test]
fn d766_power_of_two_aligns_still_run() {
    let src = include_str!("../fixtures/c/d766_power_of_two_aligns.c");
    let rc = run_gcc_cross_check("d766-power-of-two-aligns", src);
    assert_eq!(rc, 0);
}

#[test]
fn d780_align_bounds_still_run() {
    let src = include_str!("../fixtures/c/d780_align_bounds.c");
    let rc = run_gcc_cross_check("d780-align-bounds", src);
    assert_eq!(rc, 0);
}

#[test]
fn d767_alignment_not_reduced_still_run() {
    let src = include_str!("../fixtures/c/d767_alignment_not_reduced.c");
    let rc = run_gcc_cross_check("d767-alignment-not-reduced", src);
    assert_eq!(rc, 0);
}

#[test]
fn d785_alignof_declared_object_still_run() {
    let src = include_str!("../fixtures/c/d785_alignof_declared_object.c");
    let rc = run_gcc_cross_check("d785-alignof-declared-object", src);
    assert_eq!(rc, 0);
}

#[test]
fn d778_block_thread_local_refuses_only_the_implicit_auto_form() {
    // 收侧：gcc 全收（`.work_tmp/st_d778/b/c1.sh` 的 K1–K10 逐形量过）
    let accepted: &[&str] = &[
        "void f(void) { static _Thread_local int v; (void)v; }",
        "void f(void) { _Thread_local static int v; (void)v; }",
        "void f(void) { extern _Thread_local int v; (void)v; }",
        "void f(void) { _Thread_local extern int v; (void)v; }",
        "void f(void) { static _Thread_local int arr[3]; arr[0] = 1; (void)arr; }",
        "void f(void) { static _Thread_local struct S { int a; char b; } s; s.a = 1; (void)s; }",
        "_Thread_local int g;",
        "__thread int g;",
        "void f(void) { extern __thread int g; (void)g; }",
        "int g;",
    ];
    for (i, src) in accepted.iter().enumerate() {
        let (out, obj) = run_object_test_flags(&format!("d778-acc-{i}"), src, &["-std=gnu2x"]);
        let ok = out.status.success() && obj.exists();
        let _ = std::fs::remove_file(&obj);
        assert!(
            ok,
            "D778: gcc 收的形被本站判死（rc={:?}）: {src}\n{}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    // 拒侧：gcc 非零退出且不落产物（`W1`–`W9` 那几形）
    let refused: &[&str] = &[
        "void f(void) { _Thread_local int v; (void)v; }",
        "void f(void) { __thread int v; (void)v; }",
        "void f(void) { _Alignas(8) _Thread_local int v; (void)v; }",
        "void f(void) { _Thread_local int v = 1; (void)v; }",
        "void f(void) { _Thread_local long arr[4]; (void)arr; }",
    ];
    for (i, src) in refused.iter().enumerate() {
        let (out, obj) = run_object_test_flags(&format!("d778-rej-{i}"), src, &["-std=gnu2x"]);
        let leaked = out.status.success() || obj.exists();
        let _ = std::fs::remove_file(&obj);
        assert!(
            !leaked,
            "D778: 隐含 auto + `_Thread_local` 那一形仍在**落产物**（gcc 不落）: {src}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn d788_static_assert_conditions_still_run_and_refuse_what_gcc_refuses() {
    let src = include_str!("../fixtures/c/d788_static_assert_conditions.c");
    let rc = run_gcc_cross_check("d788-static-assert-conditions", src);
    assert_eq!(rc, 0);

    let refused: &[&str] = &[
        "_Static_assert(0, \"boom\"); int main(void){return 0;}",
        "_Static_assert(0);",
        "_Static_assert(2 * 3 == 7, \"math is broken\");",
        "_Static_assert(2 > 3, \"cmp\");",
        "enum { E = 4 }; _Static_assert(E == 5, \"e\");",
        "_Alignas(32) char b; _Static_assert(__alignof__(b) == 1, \"d785-false\");",
        "_Static_assert(0, \"a\" \"b\");",
        "void f(void){ _Static_assert(0, \"blk\"); }",
        "struct S { int a; _Static_assert(0, \"in-struct\"); };",
    ];
    for (i, src) in refused.iter().enumerate() {
        let (out, obj) = run_object_test_flags(&format!("d788-rej-{i}"), src, &["-std=gnu2x"]);
        let leaked = out.status.success() || obj.exists();
        let _ = std::fs::remove_file(&obj);
        assert!(
            !leaked,
            "D788: 条件为假的断言仍在落产物（gcc 不落）: {src}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn d783_alignas_after_type_name_accepts_and_lands() {
    let src = include_str!("../fixtures/c/d783_alignas_after_type_name.c");
    let rc = run_gcc_cross_check("d783-alignas-after-type-name", src);
    assert_eq!(rc, 0);

    let accepted: &[&str] = &[
        "typedef int T; T _Alignas(4) v;",
        "typedef int T; T _Alignas(4) v = 1;",
        "typedef long L; L _Alignas(16) v;",
        "typedef int T; T _Alignas(8) v[4];",
        "typedef int T; T _Alignas(T) v;",
        "typedef int T; T _Alignas(4) v, w;",
        "typedef unsigned char U8; U8 _Alignas(32) buf[64];",
        "typedef int T; extern T _Alignas(4) ev;",
        "struct S { int a; }; typedef struct S SS; SS _Alignas(8) s;",
        "void f(void) { typedef int T; T _Alignas(32) v; (void)v; }",
    ];
    for (i, src) in accepted.iter().enumerate() {
        let (out, obj) = run_object_test_flags(&format!("d783-acc-{i}"), src, &["-std=gnu2x"]);
        let ok = out.status.success() && obj.exists();
        let _ = std::fs::remove_file(&obj);
        assert!(
            ok,
            "D783: gcc 各模式都收的形仍被本站拒掉: {src}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    // 同一枚夹位在 **C11/C17** 也收（实测 gcc `gnu17` 下 `rc=0` 落产物）⇒ 不许只在 C23 档通
    let (out, obj) =
        run_object_test_flags("d783-acc-gnu17", "typedef int T; T _Alignas(8) v;", &["-std=gnu17"]);
    let ok = out.status.success() && obj.exists();
    let _ = std::fs::remove_file(&obj);
    assert!(ok, "D783: `_Alignas` 是 C11 拼法，非 C23 档也要吃");
}

#[test]
fn d796_static_assert_spelling_reads_the_mode_flag() {
    let rc = run_gcc_cross_check(
        "d796-static-assert-mode-flag",
        include_str!("../fixtures/c/d796_static_assert_mode_flag.c"),
    );
    assert_eq!(rc, 0);

    let probe = |tag: &str, mode: &str, src: &str, want_ok: bool, i: usize| {
        let flag = format!("-std={mode}");
        let (out, obj) = run_object_test_flags(&format!("d796-{tag}-{i}"), src, &[flag.as_str()]);
        let got_ok = out.status.success() && obj.exists();
        let _ = std::fs::remove_file(&obj);
        assert_eq!(
            got_ok,
            want_ok,
            "D796: `[{mode}]` 的「{src}」期望 {}，实到 rc={:?} 报文: {}",
            if want_ok {
                "收且落产物"
            } else {
                "拒且不落产物"
            },
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
    };

    // 拒侧：非 C23 档里这一枚拼法不是断言（实测 `post_c1.log` 的 S1/S2/S5/S11/S13/S16/R9，
    // gcc 一律 `rc=1` 不落产物）。修前本站七形全 `rc=0` 落产物。
    let refused: &[(&str, &str)] = &[
        ("gnu11", "static_assert(1, \"ok\");"),
        ("gnu17", "static_assert(1, \"ok\");"),
        ("c11", "static_assert(1, \"ok\");"),
        ("gnu11", "static_assert(0, \"bad\");"),
        ("gnu11", "struct S { static_assert(1, \"m\"); int x; };"),
        ("gnu11", "static_assert(1);"),
        ("gnu11", "static_assert(1, \"ok\");\nint static_assert;"),
    ];
    for (i, (mode, src)) in refused.iter().enumerate() {
        probe("ref", mode, src, false, i);
    }

    // 收侧（非 C23）：普通标识符的十形 + `_Static_assert` 的各位置，gcc 一律 `rc=0` 落产物。
    // 前五形修前也收；第六形（`R6`：块作用域给它的对象赋值）修前被本站的声明起始闸门**过拒** ⇒ 本站补上。
    let accepted_old: &[(&str, &str)] = &[
        ("gnu11", "int static_assert = 1; int use(void){ return static_assert; }"),
        ("gnu11", "void static_assert(int x, const char *s);"),
        ("gnu11", "int static_assert(int a){ return a; }"),
        ("gnu11", "struct static_assert { int a; }; struct static_assert s;"),
        ("gnu11", "int f(int static_assert){ return static_assert; }"),
        ("gnu17", "int static_assert; void f(void){ static_assert = 1; }"),
        ("gnu11", "void f(void){ struct S { int static_assert; }; }"),
        ("gnu11", "_Static_assert(1, \"ok\");"),
        ("gnu11", "void f(void){ _Static_assert(1, \"b\"); }"),
        ("gnu11", "struct S { _Static_assert(1, \"m\"); int x; };"),
        ("gnu17", "_Static_assert(sizeof(long) == 8, \"sz\");"),
    ];
    for (i, (mode, src)) in accepted_old.iter().enumerate() {
        probe("old", mode, src, true, i);
    }

    // 收侧（C23）：三位置的断言 + 无消息形，gcc 一律 `rc=0` 落产物。
    let accepted_c23: &[&str] = &[
        "static_assert(1, \"ok\");",
        "static_assert(1);",
        "void f(void){ static_assert(1, \"b\"); }",
        "struct S { static_assert(1, \"m\"); int x; };",
        "static_assert(sizeof(int) == 4, \"sz\");",
        "static_assert(1, \"ok\"); static_assert(1, \"again\");",
    ];
    for (i, src) in accepted_c23.iter().enumerate() {
        probe("c23", "gnu2x", src, true, i);
    }
}

#[test]
fn d802_alignas_on_function_declarator_refuses_and_lands_nothing() {
    let rc = run_gcc_cross_check(
        "d802-alignas-not-on-functions",
        include_str!("../fixtures/c/d802_alignas_not_on_functions.c"),
    );
    assert_eq!(rc, 0);

    let probe = |tag: &str, mode: &str, src: &str, want_ok: bool, i: usize| {
        let flag = format!("-std={mode}");
        let (out, obj) = run_object_test_flags(&format!("d802-{tag}-{i}"), src, &[flag.as_str()]);
        let got_ok = out.status.success() && obj.exists();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        let _ = std::fs::remove_file(&obj);
        assert_eq!(
            got_ok,
            want_ok,
            "D802: `[{mode}]` 的「{src}」期望 {}，实到 rc={:?}\n{err}",
            if want_ok {
                "收且落产物"
            } else {
                "拒且不落产物"
            },
            out.status.code()
        );
        if !want_ok {
            assert!(
                err.contains("alignment specified for function"),
                "D802: 拒侧要交 gcc 那一句（逐字）：{src}\n{err}"
            );
        }
    };

    // 拒侧：两位置 × 声明/定义 × 四档模式（实测 gcc 全部 `rc=1` 不落产物）
    let refused: &[(&str, &str)] = &[
        ("gnu2x", "_Alignas(8) void f(void);"),
        ("gnu2x", "typedef int T; T _Alignas(8) f(void);"),
        ("gnu2x", "_Alignas(8) void f(void){}"),
        ("gnu2x", "typedef int T; T _Alignas(8) f(void){return 0;}"),
        ("gnu2x", "void f(void) { _Alignas(8) void g(void); }"),
        ("gnu2x", "alignas(8) void f(void);"),
        ("gnu2x", "_Alignas(8) int f(void), g(void);"),
        ("gnu2x", "_Alignas(int) void f(void);"),
        ("gnu2x", "_Alignas(0) void f(void);"),
        ("gnu2x", "extern _Alignas(8) void f(void);"),
        ("gnu2x", "_Alignas(8) static inline void f(void){}"),
        ("gnu2x", "typedef int FT(void); FT _Alignas(8) f;"),
        ("gnu11", "_Alignas(8) void f(void);"),
        ("c11", "_Alignas(8) void f(void);"),
        ("gnu23", "_Alignas(8) void f(void);"),
        ("gnu17", "typedef int T; T _Alignas(8) f(void);"),
        ("gnu23", "alignas(8) void f(void);"),
        ("gnu2x", "_Alignas(8) void f(void); int v;"),
        ("gnu2x", "_Alignas(8) struct S { int a; } f(void);"),
        ("gnu2x", "struct S { int a; }; _Alignas(8) struct S v, f(void);"),
        ("gnu2x", "_Alignas(8) union U { int a; } u, f(void);"),
        ("gnu2x", "_Alignas(8) enum E { A } f(void);"),
    ];
    for (i, (mode, src)) in refused.iter().enumerate() {
        probe("ref", mode, src, false, i);
    }

    // 收侧（本站那一问不许越界）：对象两圈、指针到函数、函数指针成员、属性贴函数。
    let accepted: &[(&str, &str)] = &[
        ("gnu2x", "_Alignas(8) int v;"),
        ("gnu2x", "typedef int T; T _Alignas(8) v;"),
        ("gnu2x", "_Alignas(8) int arr[4];"),
        ("gnu2x", "typedef int T; T _Alignas(16) v = 3;"),
        ("gnu2x", "_Alignas(8) int (*fp)(void);"),
        ("gnu2x", "typedef int T; T _Alignas(8) *vp;"),
        ("gnu2x", "struct S { _Alignas(8) void (*op)(void); };"),
        ("gnu2x", "__attribute__((aligned(8))) void f(void);"),
        ("gnu2x", "__attribute__((aligned(8))) int v;"),
        ("gnu2x", "void f(void) __attribute__((aligned(32)));"),
        ("gnu11", "void f(void); int _Alignas(16) v;"),
        ("gnu23", "typedef int T; T _Alignas(8) v; void g(void);"),
        ("gnu2x", "void f(void) { _Alignas(8) int v; (void)v; }"),
        ("gnu2x", "typedef int T; T _Alignas(8) v; _Alignas(4) T u;"),
    ];
    for (i, (mode, src)) in accepted.iter().enumerate() {
        probe("acc", mode, src, true, i);
    }
}

#[test]
fn d719_file_scope_register_accepts_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d719_file_scope_register_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d719-file-scope-register", src);
    assert_eq!(rc, 0);
}

#[test]
#[cfg(unix)]
fn d698_enumerator_list_accepts_only_what_gcc_allows() {
    let src = include_str!("../fixtures/c/d698_enumerator_list_accepts_only_what_gcc_allows.c");
    let rc = run_gcc_cross_check("d698-enumerator-list", src);
    assert_eq!(rc, 0);
}

#[test]
fn permissive_does_not_downgrade_an_unknown_type() {
    let src = "unknown_t x = 0;\nint main(void) { return (int)x; }\n";
    // D1097: 文件名带**用例名** —— 见上面 `permissive_unknown_typedef_warns` 的说明
    // (同一测试二进制内 `std::process::id()` 相同 ⇒ 同名文件并行时互相删除)。
    let path = std::env::temp_dir().join(format!("dcc-perm-unknown-type-{}.c", std::process::id()));
    fs::write(&path, src).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fpermissive", "-fsyntax-only"])
        .arg(&path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "D846: `-fpermissive` 不该收下 gcc 拒的未知类型 ⇒ {stderr}"
    );
    assert!(stderr.contains("E0009"), "D846: 该由 `E0009` 答 ⇒ {stderr}");
    assert!(!stderr.contains("W0002"), "D846: 那份降档抄本必须一处不剩 ⇒ {stderr}");
}

#[test]
fn unknown_variable_read_asks_name_lookup_not_implicit_function() {
    // 2026-11-08 改钉：与 `unknown_variable_read_is_not_implicit_function_warning`
    // 共用同一 stem 会让两个并行测试互删临时 `.c` ⇒ 换独一名（固定路径假红）。
    let output = run_syntax_test(
        "unknown-variable-read-d828",
        "int main(void) { return missing_variable; }\n",
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "D828: gcc 拒的这一形（未声明的名字）本站也得拒 ⇒ {stderr}"
    );
    assert!(
        stderr.contains("‘missing_variable’ undeclared (first use in this function)"),
        "D828: 该由名字查找答、并点名那一枚名字 ⇒ {stderr}"
    );
    assert!(
        !stderr.contains("W1000") && !stderr.contains("E0017"),
        "non-call identifier should not use implicit function diagnostics: {stderr}"
    );
}

#[test]
fn c_subscript_valid_shapes_match_gcc_at_all_levels() {
    harness::assert_all_levels_match_gcc(
        "c-subscript-valid",
        include_str!("../fixtures/c/subscript_valid_shapes.c"),
        "下标判据把合法形一起拒了（反向下标 / 数组基数 / 窄整型与 enum 索引 / 向量 / VLA / 成员数组）",
    );
}

#[test]
fn c_subscript_type_errors_are_rejected() {
    let src = include_str!("../fixtures/c/subscript_type_errors.c");
    let out = run_syntax_test("c-subscript-errors", src);
    assert!(
        !out.status.success(),
        "八形非法下标必须被拒绝，却编过了：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    for needle in [
        "subscripted value is neither array nor pointer nor vector",
        "array subscript has non-integer type",
        "invalid use of void expression",
        "subscripted value is pointer to function",
    ] {
        assert!(stderr.contains(needle), "缺少判据「{needle}」：\n{stderr}");
    }
    // 逐形计数：合并成一条也「算拒绝」，但那样就看不出少写了哪一形。
    for (needle, want) in [
        ("subscripted value is neither array nor pointer nor vector", 4),
        ("array subscript has non-integer type", 2),
        ("invalid use of void expression", 1),
        ("subscripted value is pointer to function", 1),
    ] {
        let got = stderr.matches(needle).count();
        assert_eq!(got, want, "判据「{needle}」的条数");
    }
    if harness::tool_exists("gcc") {
        let dir = std::env::temp_dir();
        let sp = dir.join(format!("dcc-c-subscript-errors-{}.c", std::process::id()));
        std::fs::write(&sp, src).expect("写夹具");
        let g = host_gcc_command()
            .args(["-fsyntax-only", "-std=c11"])
            .arg(&sp)
            .output()
            .expect("跑 gcc");
        let _ = std::fs::remove_file(&sp);
        assert!(
            !g.status.success(),
            "同一份源 gcc 也必须拒绝（否则本站是在过度拒绝合法 C）：{}",
            String::from_utf8_lossy(&g.stderr)
        );
    }
}

#[test]
fn c_paren_array_declarator_matches_gcc_at_all_levels() {
    harness::assert_all_levels_match_gcc(
        "c-paren-array-decl",
        include_str!("../fixtures/c/paren_array_declarator.c"),
        "括号声明符的数组后缀被丢掉或记成指针（参数没衰减 / sizeof 记成 8 / 多维只剥最外层）",
    );
}

#[test]
fn c_array_dim_valid_bounds_match_gcc_at_all_levels() {
    harness::assert_all_levels_match_gcc(
        "c-array-dim-valid",
        include_str!("../fixtures/c/array_dim_valid_bounds.c"),
        "数组维度判据把 gcc 收的形拒了（零长 / 布尔常量 / 枚举 / char 字面量 / unsigned 常量 / VLA）",
    );
}

#[test]
fn c_array_dim_bad_bounds_are_rejected_in_every_declarator_context() {
    for (tag, src, needle) in [
        ("neg-file", "int neg[-1];\n", "size of array is negative"),
        ("neg-block", "void f(void){ int neg[-1]; }\n", "size of array is negative"),
        ("neg-member", "struct S { int a[-1]; };\n", "size of array is negative"),
        ("neg-typedef", "typedef int T[-1];\n", "size of array is negative"),
        ("neg-param", "void f(int a[-1]);\n", "size of array is negative"),
        ("dim-float", "int fl[2.5];\n", "size of array has non-integer type"),
        ("dim-ptr", "int *p; int a[p];\n", "size of array has non-integer type"),
    ] {
        let out = run_syntax_test(tag, src);
        assert!(!out.status.success(), "{tag}: 必须被拒绝，却编过了：{src}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(needle), "{tag}: 拒的理由不是「{needle}」：\n{stderr}");
        if harness::tool_exists("gcc") {
            let path = std::env::temp_dir().join(format!("dcc-adb-{tag}-{}.c", std::process::id()));
            std::fs::write(&path, src).expect("写夹具");
            let g = host_gcc_command()
                .args(["-fsyntax-only", "-std=gnu11"])
                .arg(&path)
                .output()
                .expect("跑 gcc");
            let _ = std::fs::remove_file(&path);
            assert!(
                !g.status.success(),
                "{tag}: 同一份源 gcc 也必须拒绝（否则本站是在过度拒绝合法 C）：{src}"
            );
        }
    }
}

#[test]
fn c_paren_declarator_suffix_does_not_widen_the_language() {
    for (tag, src) in [
        ("c-paren-ret-array", "int (bad)(void)[3];\n"),
        // 非括号对照：同一判据与括号形式无关（只测括号形就看不出「整条后缀链
        // 都收下了函数返回数组」这种过宽）。
        ("c-plain-ret-array", "int bad(void)[3];\n"),
        ("c-paren-ret-void-array", "void (f)(int x)[2];\n"),
        ("c-paren-array-of-func", "int (a)[3](void);\n"),
    ] {
        let out = run_syntax_test(tag, src);
        assert!(!out.status.success(), "{tag}: 必须被拒绝，却编过了：{src}");
        if harness::tool_exists("gcc") {
            let path = std::env::temp_dir().join(format!("dcc-{tag}-{}.c", std::process::id()));
            std::fs::write(&path, src).expect("写夹具");
            let g = host_gcc_command()
                .args(["-fsyntax-only", "-std=c11"])
                .arg(&path)
                .output()
                .expect("跑 gcc");
            let _ = std::fs::remove_file(&path);
            assert!(
                !g.status.success(),
                "{tag}: 同一份源 gcc 也必须拒绝（否则本站是在过度拒绝合法 C）：{src}"
            );
        }
    }
}

#[test]
fn c_complex_inner_type_matrix_matches_gcc_at_all_levels() {
    harness::assert_all_levels_match_gcc(
        "c-complex-inner-matrix",
        include_str!("../fixtures/c/complex_inner_matrix.c"),
        "复数内型转换矩阵与 gcc 不同（逐分量转换 / 分量地址约定 / x87↔SSE 换轨 / 地址-数据交付形态之一失守）",
    );
}

#[test]
fn c_complex_inner_conversion_keeps_the_rejected_side_with_gcc() {
    for (tag, src, needle) in [
        (
            "cx-agg-to-complex",
            "struct S { int a; };\nvoid f(void){ struct S s; _Complex double c = (_Complex double) s; }\n",
            "unsupported cast involving complex type",
        ),
        (
            "cx-to-voidptr",
            "void f(void){ _Complex double cd; void *p = (void *) cd; }\n",
            "unsupported cast involving complex type",
        ),
        (
            "cx-to-cxptr",
            "void f(void){ _Complex double cd; _Complex double *p = (_Complex double *) cd; }\n",
            "unsupported cast involving complex type",
        ),
        (
            "cx-relational",
            "void f(void){ _Complex double cd; _Complex int ci; cd + ci < cd; }\n",
            "unsupported complex operation",
        ),
    ] {
        let out = run_syntax_test(tag, src);
        assert!(
            !out.status.success(),
            "{tag}: 必须被拒绝，却编过了：{src}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(needle),
            "{tag}: 拒的理由不是「{needle}」：\n{stderr}"
        );
        if harness::tool_exists("gcc") {
            let path = std::env::temp_dir().join(format!("dcc-cxrej-{tag}-{}.c", std::process::id()));
            std::fs::write(&path, src).expect("写夹具");
            let g = host_gcc_command()
                .args(["-fsyntax-only", "-std=gnu11"])
                .arg(&path)
                .output()
                .expect("跑 gcc");
            let _ = std::fs::remove_file(&path);
            assert!(
                !g.status.success(),
                "{tag}: 同一份源 gcc 也必须拒绝（否则本站是在过度拒绝合法 C）：{src}"
            );
        }
    }
}

#[test]
fn d795_tls_object_access_uses_local_exec_relocs() {
    let cases: [(&str, &str, &str); 12] = [
        ("d795-tls-arr", "tarr", "_Thread_local int tarr[3]; int use(void){ tarr[2]=6; return tarr[2]; }"),
        ("d795-tls-static", "sarr", "static _Thread_local int sarr[3]; int use(void){ sarr[1]=4; return sarr[1]; }"),
        ("d795-tls-struct", "tst", "_Thread_local struct S { int a; char b; long c; } tst; int use(void){ tst.c=1; return tst.a; }"),
        ("d795-tls-scalar", "g", "_Thread_local int g; int use(void){ g=5; return g; }"),
        ("d795-tls-char", "ch", "__thread char ch; int use(void){ ch=3; return ch; }"),
        ("d795-tls-short", "sh", "_Thread_local short sh; int use(void){ sh=-4; return sh; }"),
        ("d795-tls-long", "l2", "_Thread_local int i1; _Thread_local long l2; int use(void){ l2=9; return (int)l2; }"),
        ("d795-tls-double", "d", "_Thread_local double d; double use(void){ d=1.5; return d; }"),
        ("d795-tls-float", "f", "_Thread_local float f; float use(void){ f=2.5f; return f; }"),
        ("d795-tls-longdouble", "ld", "_Thread_local long double ld; long double use(void){ ld=3.25L; return ld; }"),
        ("d795-tls-indexed", "arr", "_Thread_local int arr[8]; int use(int i){ arr[i]=i; return arr[i]; }"),
        ("d795-tls-c23", "t3", "thread_local int t3; int use(void){ t3=3; return t3; }"),
    ];
    for (tag, sym, src) in cases {
        // `thread_local` 是 C23 拼法（本站的默认档是 gnu11，那一档它就不是关键字），
        // 所以逐形都显式 `-std=gnu2x`，与 gcc 那一侧的 `-std=gnu2x` 同尺。
        let (out, obj) = run_object_test_flags(tag, src, &["-std=gnu2x"]);
        assert!(out.status.success(), "{tag}: 编译失败 {}", String::from_utf8_lossy(&out.stderr));
        let syms = Command::new("readelf")
            .args(["-sW", &obj.to_string_lossy()])
            .output()
            .expect("readelf -sW");
        assert!(syms.status.success(), "{tag}: readelf -sW 失败");
        let sym_text = String::from_utf8_lossy(&syms.stdout).into_owned();
        assert!(
            sym_text
                .lines()
                .any(|l| l.split_whitespace().nth(3) == Some("TLS")
                    && l.split_whitespace().last() == Some(sym)),
            "{tag}: 夹具的 TLS 符号 {sym} 没以 TLS 类型进 symtab：{sym_text}"
        );
        let rels = readelf_relocations(&obj);
        let pc32_on_tls: Vec<&str> = rels
            .lines()
            .filter(|l| l.contains("R_X86_64_PC32"))
            .filter(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                f.get(4).is_some_and(|s| *s == sym)
            })
            .collect();
        assert!(
            pc32_on_tls.is_empty(),
            "{tag}: TLS 符号 {sym} 被当普通对象引用（RIP 相对）：{pc32_on_tls:?}\n全部重定位：{rels}"
        );
        let tpoff = rels
            .lines()
            .filter(|l| l.contains("R_X86_64_TPOFF32") && l.split_whitespace().nth(4) == Some(sym))
            .count();
        assert!(
            tpoff > 0,
            "{tag}: 没交出一枚指向 {sym} 的 R_X86_64_TPOFF32（gcc 同形交的就是这一种）\n全部重定位：{rels}"
        );
        let _ = fs::remove_file(&obj);
    }
}

#[test]
fn d795_tls_local_exec_values_match_gcc() {
    let src = include_str!("../fixtures/c/d795_tls_local_exec.c");
    let rc = run_gcc_cross_check("d795-tls-local-exec", src);
    assert_eq!(rc, 0, "D795 夹具应自证归零");
}

#[test]
fn d795_tls_per_thread_slots_are_distinct() {
    let src = r#"#include <stdio.h>
#include <pthread.h>
_Thread_local int mine;
_Thread_local int arr[8];
static void *th(void *a){ int k = (int)(long)a; mine = k;
  for (int i = 0; i < 8; i++) arr[i] = k + i;
  for (int i = 0; i < 8; i++) if (arr[i] != k + i || mine != k) return (void*)1;
  return (void*)(long)arr[3]; }
int main(void){ pthread_t x, y; void *r1, *r2;
  mine = 99;
  pthread_create(&x, 0, th, (void*)10); pthread_create(&y, 0, th, (void*)20);
  pthread_join(x, &r1); pthread_join(y, &r2);
  printf("%d %d %d\n", (int)(long)r1, (int)(long)r2, mine); return 0; }
"#;
    let rc = run_gcc_cross_check("d795-tls-threads", src);
    assert_eq!(rc, 0);
}

#[test]
fn d808_tls_storage_on_function_declarator_refuses_and_lands_nothing() {
    let refused: [(&str, &str, &str); 14] = [
        ("P1", "_Thread_local void f(void);", "invalid storage class for function ‘f’"),
        ("P2", "__thread void f(void);", "invalid storage class for function ‘f’"),
        ("P3", "thread_local void f(void);", "invalid storage class for function ‘f’"),
        (
            "P4",
            "_Thread_local void f(int, void (*)(int));",
            "invalid storage class for function ‘f’",
        ),
        (
            "C6",
            "_Thread_local void f(void), g(void);",
            "invalid storage class for function ‘g’",
        ),
        (
            "C2",
            "extern _Thread_local void f(void);",
            "invalid storage class for function ‘f’",
        ),
        (
            "C3",
            "static _Thread_local void f(void);",
            "invalid storage class for function ‘f’",
        ),
        (
            "C4",
            "_Thread_local inline void f(void);",
            "invalid storage class for function ‘f’",
        ),
        (
            "C8",
            "_Thread_local _Noreturn void f(void);",
            "invalid storage class for function ‘f’",
        ),
        (
            "K8",
            "typedef void FT(void); _Thread_local FT fp;",
            "invalid storage class for function ‘fp’",
        ),
        (
            "S1",
            "struct S { int a; }; _Thread_local struct S f(void);",
            "invalid storage class for function ‘f’",
        ),
        (
            "D1",
            "_Thread_local void f(void) { }",
            "function definition declared ‘_Thread_local’",
        ),
        ("D2", "__thread void f(void) { }", "function definition declared ‘__thread’"),
        (
            "D3",
            "thread_local void f(void) { }",
            "function definition declared ‘_Thread_local’",
        ),
    ];
    for (tag, src, msg) in refused {
        let (out, obj) = run_object_test_flags(&format!("d808-{tag}"), src, &["-std=gnu2x"]);
        assert!(!out.status.success(), "d808 {tag}: `{src}` 该拒，却 rc=0 落产物");
        assert!(!obj.exists(), "d808 {tag}: 拒了还留下产物 {}", obj.display());
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(text.contains(msg), "d808 {tag}: 没交那一句 {msg}，实得 {text}");
        let _ = fs::remove_file(&obj);
    }
    // 块作用域的两臂：没写 static/extern 是 D778 那句，写了回到 invalid storage class
    for (tag, src, msg) in [
        (
            "B1",
            "void g(void) { _Thread_local void f(void); }",
            "function-scope ‘f’ implicitly auto and declared ‘_Thread_local’",
        ),
        (
            "B2",
            "void g(void) { __thread void f(void); }",
            "function-scope ‘f’ implicitly auto and declared ‘__thread’",
        ),
        (
            "B3",
            "void g(void) { extern _Thread_local void f(void); }",
            "invalid storage class for function ‘f’",
        ),
    ] {
        let (out, obj) = run_object_test_flags(&format!("d808-{tag}"), src, &["-std=gnu2x"]);
        assert!(!out.status.success(), "d808 {tag}: `{src}` 该拒");
        assert!(!obj.exists(), "d808 {tag}: 拒了还留下产物");
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(text.contains(msg), "d808 {tag}: 没交那一句 {msg}，实得 {text}");
        let _ = fs::remove_file(&obj);
    }
    // 反面：合法形一枚都不许多问（逐形 rc=0 且落产物）
    let accepted: [(&str, &str); 7] = [
        ("A1", "extern void f(void);"),
        ("A2", "static void f(void);"),
        ("A3", "_Thread_local void (*fp)(void);"),
        ("A4", "__thread void (*volatile tp)(void);"),
        ("A5", "_Thread_local int v;"),
        ("A6", "static _Thread_local void (* volatile vfp)(void);"),
        ("A7", "struct S { int a; }; _Thread_local struct S s, *sp;"),
    ];
    // 收侧逐枚要 rc=0 且落产物；A8 不在这一叠里 —— 它是「同一条声明的第二行也各自问一句」的拒侧。
    for (tag, src) in accepted.iter() {
        let (out, obj) = run_object_test_flags(&format!("d808-{tag}"), src, &["-std=gnu2x"]);
        assert!(
            out.status.success(),
            "d808 {tag}: 合法形 `{src}` 被多拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(obj.exists(), "d808 {tag}: 收了却不落产物");
        let _ = fs::remove_file(&obj);
    }
    let (out, obj) =
        run_object_test_flags("d808-A8", "_Thread_local void f(void); int v;", &["-std=gnu2x"]);
    assert!(!out.status.success(), "d808 A8: 一条声明里的第二行也该各自问一句");
    let _ = fs::remove_file(&obj);

    // tag 打头那一臂（`struct S _Thread_local f(void);`）：修前本站四形 `rc=0` 落产物，
    // 根子是那条声明的说明符循环吃掉 `_Thread_local` 却不记账（同一根子的对象侧是 🔴 `D820`）。
    for (tag, src, msg) in [
        (
            "T1",
            "struct S { int a; }; struct S _Thread_local f(void);",
            "invalid storage class for function ‘f’",
        ),
        (
            "T2",
            "struct S { int a; }; struct S __thread f(void);",
            "invalid storage class for function ‘f’",
        ),
        (
            "T3",
            "struct S { int a; }; struct S thread_local f(void);",
            "invalid storage class for function ‘f’",
        ),
        (
            "T4",
            "struct S { int a; }; struct S _Thread_local v, g(void);",
            "invalid storage class for function ‘g’",
        ),
        (
            "T5",
            "struct S { int a; }; struct S _Thread_local f(void) { return (struct S){0}; }",
            "function definition declared ‘_Thread_local’",
        ),
        (
            "T6",
            "void g(void) { struct S { int a; }; struct S _Thread_local f(void); }",
            "function-scope ‘f’ implicitly auto and declared ‘_Thread_local’",
        ),
    ] {
        let (out, obj) = run_object_test_flags(&format!("d808-{tag}"), src, &["-std=gnu2x"]);
        assert!(!out.status.success(), "d808 {tag}: `{src}` 该拒，却 rc=0 落产物");
        assert!(!obj.exists(), "d808 {tag}: 拒了还留下产物 {}", obj.display());
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(text.contains(msg), "d808 {tag}: 没交那一句 {msg}，实得 {text}");
        let _ = fs::remove_file(&obj);
    }

    // 值面：合法那一侧的夹具与 gcc 逐字节对照
    let src = include_str!("../fixtures/c/d808_tls_on_functions_accepted.c");
    assert_eq!(run_gcc_cross_check("d808-tls-accepted-values", src), 0);
}

#[test]
fn d820_tag_first_tls_objects_land_in_tls_sections() {
    let cases: [(&str, &str, &str); 5] = [
        ("d820-tag-struct", "sv", "struct S { int a; int b; }; struct S _Thread_local sv = {1, 2}; int use(void){ sv.b=5; return sv.a+sv.b; }"),
        ("d820-tag-bss", "s0", "struct S { int a; }; struct S _Thread_local s0; int use(void){ s0.a=4; return s0.a; }"),
        ("d820-tag-union", "uv", "union U { int i; long l; }; union U _Thread_local uv; int use(void){ uv.i=6; return uv.i; }"),
        ("d820-tag-enum", "ev", "enum E { EA, EB }; enum E _Thread_local ev = EB; int use(void){ ev=EA; return (int)ev; }"),
        ("d820-tag-two", "w", "struct S { int a; }; struct S _Thread_local v, w; int use(void){ w.a=2; return v.a+w.a; }"),
    ];
    for (tag, sym, src) in cases {
        let (out, obj) = run_object_test_flags(tag, src, &["-std=gnu2x"]);
        assert!(out.status.success(), "{tag}: 编译失败 {}", String::from_utf8_lossy(&out.stderr));
        let syms = Command::new("readelf")
            .args(["-sW", &obj.to_string_lossy()])
            .output()
            .expect("readelf -sW");
        let sym_text = String::from_utf8_lossy(&syms.stdout).into_owned();
        let line = sym_text
            .lines()
            .find(|l| l.split_whitespace().last() == Some(sym))
            .unwrap_or_else(|| panic!("{tag}: symtab 里没有 {sym}\n{sym_text}"));
        assert_eq!(
            line.split_whitespace().nth(3),
            Some("TLS"),
            "{tag}: {sym} 的符号种类不是 TLS（gcc 同形交 TLS）：{line}"
        );
        let rels = readelf_relocations(&obj);
        assert!(
            !rels
                .lines()
                .any(|l| l.contains("R_X86_64_PC32") && l.split_whitespace().nth(4) == Some(sym)),
            "{tag}: TLS 符号 {sym} 被当普通对象引用（RIP 相对）：{rels}"
        );
        assert!(
            rels.lines().any(|l| l.contains("R_X86_64_TPOFF32")
                && l.split_whitespace().nth(4) == Some(sym)),
            "{tag}: 没交出一枚指向 {sym} 的 R_X86_64_TPOFF32（🟢 D795 的 local-exec 形）：{rels}"
        );
        let _ = fs::remove_file(&obj);
    }
    // 值面：夹具里四枚 tag 先行的 TLS 对象逐形读写，与 gcc 逐字节对照（修前也“跑值对”，
    // 所以这一本只担保没改坏别的东西，真正咬住红线的是上面那两列）
    let src = include_str!("../fixtures/c/d820_tag_first_tls.c");
    assert_eq!(run_gcc_cross_check("d820-tag-first-tls-values", src), 0);
}

#[test]
fn d821_tls_aggregate_init_bytes_land_in_tdata() {
    let fixture = include_str!("../fixtures/c/d821_tls_aggregate_init.c");
    // 值面：一次都不赋值 ⇒ 打印的全是初值，与 gcc 逐字节对照
    assert_eq!(run_gcc_cross_check("d821-tls-aggregate-init-values", fixture), 0);

    let extra: [(&str, &str); 3] = [
        ("agg", "struct S { int a; double b; char c; };\n_Thread_local struct S s = { 1, 2.5, 3 };\n_Thread_local int arr[4] = { 10, 20, 30, 40 };\n_Thread_local char name[6] = \"abcd\";\n_Thread_local int tail = 99;\n"),
        ("mix", "_Thread_local int x = 1;\n_Thread_local int arr[4] = { 2, 3, 4, 5 };\n_Thread_local int y = 6;\n_Thread_local int bss; /* .tbss：不许往 .tdata 里补零 */\n"),
        ("part", "_Thread_local int part[4] = { 7 };\n_Thread_local long l = 5; _Thread_local long m = 6;\n"),
    ];
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    for (tag, src) in extra {
        let csrc = dir.join(format!("dcc-d821-{tag}-{pid}.c"));
        fs::write(&csrc, src).expect("write d821 source");
        let gobj = dir.join(format!("dcc-d821-{tag}-{pid}.gcc.o"));
        let g = host_gcc_command()
            .args(["-std=gnu2x", "-O0", "-w", "-c", "-o"])
            .arg(&gobj)
            .arg(&csrc)
            .output()
            .expect("gcc -c");
        assert!(
            g.status.success(),
            "d821 {tag}: gcc 编不过 {}",
            String::from_utf8_lossy(&g.stderr)
        );
        let (out, dobj) = run_object_test_flags(&format!("d821-{tag}"), src, &["-std=gnu2x"]);
        assert!(
            out.status.success(),
            "d821 {tag}: dcc 编译失败 {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let gbytes = d821_section_bytes(&gobj);
        let dbytes = d821_section_bytes(&dobj);
        let gsyms = d821_tdata_syms(&gobj);
        let dsyms = d821_tdata_syms(&dobj);
        assert!(!gsyms.is_empty(), "d821 {tag}: gcc 那一侧没读到 .tdata 里的 TLS 符号（尺坏了）");
        for (name, val, size) in &gsyms {
            let want = &gbytes[*val as usize..(*val + *size) as usize];
            let mine = dsyms
                .iter()
                .find(|(n, _, _)| n == name)
                .unwrap_or_else(|| panic!("d821 {tag}: 本站没把 {name} 发进 .tdata"));
            let got = &dbytes[mine.1 as usize..(mine.1 + mine.2) as usize];
            assert_eq!(
                got, want,
                "d821 {tag}: {name} 的初值字节与 gcc 不同（本站 {:02x?} / gcc {want:02x?}）",
                got
            );
        }
        // 本站的 `.tdata` 长度必须正好承载到最后一枚对象：多出来的字节意味着
        // **不带初值**（该进 `.tbss`）的那一枚在 `.tdata` 里占了位置（腿 L3 量过这一格）
        let covered = dsyms.iter().map(|(_, v, s)| v + s).max().unwrap_or(0);
        assert_eq!(
            dbytes.len() as u64,
            covered,
            "d821 {tag}: .tdata 长度 {} 与它承载的最后一枚对象末尾 {covered} 不符（gcc 那一侧按 32 字节一档铺，长度本就不同形 ⇒ 只与自己的符号比）",
            dbytes.len()
        );
        // 本站自己的区间不许互相盖住（修前的形状：带初值的聚合体不推进偏移 ⇒ 全叠在 0）
        let mut spans: Vec<(u64, u64)> = dsyms.iter().map(|(_, v, s)| (*v, *s)).collect();
        spans.sort();
        for w in spans.windows(2) {
            assert!(w[0].0 + w[0].1 <= w[1].0, "d821 {tag}: TLS 对象的区间互相盖住了：{spans:?}");
        }
        let _ = fs::remove_file(&csrc);
        let _ = fs::remove_file(&gobj);
        let _ = fs::remove_file(&dobj);
    }

    // 跨线程本：每枚线程各有一块**带初值的** TLS 聚合体（修前这一形 `139` 段错误）
    let threads = r#"#include <stdio.h>
#include <pthread.h>
struct S { int a; int b; };
_Thread_local struct S s = { 1, 2 };
_Thread_local int arr[4] = { 10, 20, 30, 40 };
static void *th(void *v){ int k = (int)(long)v;
  if (s.a != 1 || s.b != 2 || arr[k] != 10 + 10 * k) return (void*)1;
  s.a = k; arr[k] = 0;
  return (void*)(long)(s.b + arr[0]); }
int main(void){ pthread_t x, y; void *r1, *r2;
  pthread_create(&x, 0, th, (void*)1); pthread_create(&y, 0, th, (void*)2);
  pthread_join(x, &r1); pthread_join(y, &r2);
  printf("%d %d %d %d\n", (int)(long)r1, (int)(long)r2, s.a, arr[1]); return 0; }
"#;
    assert_eq!(run_gcc_cross_check("d821-tls-aggregate-threads", threads), 0);
}

fn d821_section_bytes(obj: &std::path::Path) -> Vec<u8> {
    let out = obj.with_extension("tdata.bin");
    let ok = Command::new("objcopy")
        .args(["-O", "binary", "--only-section=.tdata"])
        .arg(obj)
        .arg(&out)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        let _ = fs::remove_file(&out);
        panic!("d821: objcopy 读不出 {} 的 .tdata", obj.display());
    }
    let bytes = fs::read(&out).unwrap_or_default();
    let _ = fs::remove_file(&out);
    bytes
}

fn d821_tdata_syms(obj: &std::path::Path) -> Vec<(String, u64, u64)> {
    let idx = {
        let out = Command::new("readelf")
            .args(["-SW", &obj.to_string_lossy()])
            .output()
            .expect("readelf -SW");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find(|l| {
                let (Some(_), Some(b)) = (l.find('['), l.find(']')) else {
                    return false;
                };
                l[b + 1..].trim_start().starts_with(".tdata")
            })
            .map(|l| {
                let (a, b) = (l.find('[').unwrap(), l.find(']').unwrap());
                l[a + 1..b].trim().to_string()
            })
            .unwrap_or_default()
    };
    let out = Command::new("readelf")
        .args(["-sW", &obj.to_string_lossy()])
        .output()
        .expect("readelf -sW");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut syms = Vec::new();
    for l in text.lines().skip(2) {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 8 || f[3] != "TLS" || f[6] != idx {
            continue;
        }
        let size: u64 = f[2].parse().unwrap_or(0);
        if size == 0 {
            continue;
        }
        let val = u64::from_str_radix(f[1], 16).unwrap_or(0);
        syms.push((f[7].to_string(), val, size));
    }
    syms
}

fn d822_rela(obj: &std::path::Path, sec: &str) -> Vec<(u64, String, String)> {
    let out = Command::new("readelf")
        .args(["-rW"])
        .arg(obj)
        .output()
        .expect("readelf -rW");
    let txt = String::from_utf8_lossy(&out.stdout).to_string();
    let mut cur = String::new();
    let mut rows = Vec::new();
    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("Relocation section '") {
            cur = rest.split('\'').next().unwrap_or("").to_string();
            continue;
        }
        if cur != sec {
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 5 || !f[0].chars().all(|c| c.is_ascii_hexdigit()) || f[0].len() < 16 {
            continue;
        }
        rows.push((u64::from_str_radix(f[0], 16).unwrap_or(0), f[2].to_string(), f[4..].join("")));
    }
    rows
}

fn d822_section_len(obj: &std::path::Path, name: &str) -> Option<u64> {
    let out = Command::new("readelf")
        .args(["-SW"])
        .arg(obj)
        .output()
        .expect("readelf -SW");
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if let Some(i) = f.iter().position(|x| *x == name) {
            if f.len() > i + 4 {
                return u64::from_str_radix(f[i + 4], 16).ok();
            }
        }
    }
    None
}

#[test]
fn d822_tls_pointer_initializers_land_in_rela_tdata() {
    let fixture = include_str!("../fixtures/c/d822_tls_ptr_init.c");
    // 值面：一次都不赋值 ⇒ 打印的全是初值
    assert_eq!(run_gcc_cross_check("d822-tls-ptr-init-values", fixture), 0);
    let shapes: [(&str, &str); 6] = [
        ("sptr", "_Thread_local char *s = \"hi\";\nint main(void){ return s[0] == 104 ? 0 : 1; }\n"),
        ("stat", "static _Thread_local char *s = \"hi\";\nint main(void){ return s[0] == 104 ? 0 : 1; }\n"),
        ("tbl", "_Thread_local char *tbl[2] = { \"a\", \"b\" };\nint main(void){ return tbl[0][0] == 97 ? 0 : 1; }\n"),
        ("obj", "struct S { int *p; };\nint g = 7;\n_Thread_local struct S v = { &g };\n_Thread_local int *p = &g;\nint main(void){ return *v.p + *p == 14 ? 0 : 1; }\n"),
        ("addend", "int ga[4];\n_Thread_local int *p = &ga[2];\nint main(void){ ga[2] = 5; return *p == 5 ? 0 : 1; }\n"),
        ("fnptr", "void f(void){}\n_Thread_local void (*fp)(void) = f;\nint main(void){ return fp == f ? 0 : 1; }\n"),
    ];
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    for (tag, src) in shapes {
        let csrc = dir.join(format!("dcc-d822-{tag}-{pid}.c"));
        fs::write(&csrc, src).expect("write d822 source");
        let gobj = dir.join(format!("dcc-d822-{tag}-{pid}.gcc.o"));
        let g = host_gcc_command()
            .args(["-std=gnu2x", "-O0", "-w", "-c", "-o"])
            .arg(&gobj)
            .arg(&csrc)
            .output()
            .expect("gcc -c");
        assert!(
            g.status.success(),
            "d822 {tag}: gcc 编不过 {}",
            String::from_utf8_lossy(&g.stderr)
        );
        let (out, dobj) = run_object_test_flags(&format!("d822-{tag}"), src, &["-std=gnu2x"]);
        assert!(
            out.status.success(),
            "d822 {tag}: dcc 编译失败 {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let grels = d822_rela(&gobj, ".rela.tdata");
        let drels = d822_rela(&dobj, ".rela.tdata");
        assert!(!grels.is_empty(), "d822 {tag}: gcc 那一侧没有 .rela.tdata（尺坏了）");
        // 判据不比符号名：gcc 发节符号 + addend、本站发对象符号，两种都合法
        //（实测 A13：gcc `.data+0` / 本站 `loc+0`，跑值同为 9）
        let key = |v: &Vec<(u64, String, String)>| -> Vec<(u64, String)> {
            v.iter().map(|(o, t, _)| (*o, t.clone())).collect()
        };
        assert_eq!(
            key(&drels),
            key(&grels),
            "d822 {tag}: .rela.tdata 的条目与 gcc 不同（本站 {:?} / gcc {:?}）",
            drels,
            grels
        );
        // `.rela.data` 里不许留下越界的条目 —— 那正是修前那一格：偏移其实是 `.tdata` 内的
        let ddata_len = d822_section_len(&dobj, ".data").unwrap_or(0);
        for (off, ty, sym) in d822_rela(&dobj, ".rela.data") {
            assert!(
                off + 8 <= ddata_len.max(8),
                "d822 {tag}: .rela.data@{off} ({ty} {sym}) 越出 .data（{ddata_len} 字节）⇒ 记错节"
            );
        }
        // 交真 ld 那一档必须收（修前：`E0202 cc link failed`，宿主 `ld.bfd` 拒我们的 `.o`）
        let dexe = dir.join(format!("dcc-d822-{tag}-{pid}.x"));
        let link = host_gcc_command()
            .args(["-no-pie", "-O0", "-w", "-o"])
            .arg(&dexe)
            .arg(&dobj)
            .output();
        assert!(
            link.expect("gcc -no-pie").status.success(),
            "d822 {tag}: 本站的 .o 交宿主 ld 被拒"
        );
        let run = Command::new(&dexe).output().expect("run");
        assert_eq!(
            run.status.code(),
            Some(0),
            "d822 {tag}: 真 ld 那一档跑回非零（{}）",
            String::from_utf8_lossy(&run.stdout)
        );
        fs::remove_file(&csrc).ok();
        fs::remove_file(&gobj).ok();
        fs::remove_file(&dobj).ok();
        fs::remove_file(&dexe).ok();
    }
}

#[test]
fn d822_does_not_patch_a_live_data_object_anymore() {
    // 行为本 X2：修前本站把 `.tdata` 槽的条目记到 `.rela.data` 上，同一枚偏移落进了
    // **活的 `d`** ⇒ `1 2 3 4` 跑成 `4202504 0 3 4`（`ld` 不报错，静默改坏别人家的字节）
    let src = "#include <stdio.h>\nstruct S { char *s; };\n_Thread_local struct S v = { \"hi\" };\nint d[4] = { 1, 2, 3, 4 };\nint main(void){ printf(\"%d %d %d %d %d\\n\", d[0], d[1], d[2], d[3], (int)v.s[0]); return 0; }\n";
    assert_eq!(run_gcc_cross_check("d822-data-witness", src), 0);
}

#[test]
fn d822_records_its_two_open_neighbors() {
    // 🔴 `D823` **已由 `D823` 站收掉** ⇒ 这一枚本跟着改判：两侧同拒、都不落产物。
    // 同族里那一枚块作用域的（🔴 `D829`）**也已由 `D829` 站收掉** ⇒ 下面一并改判成拒。
    let tls_addr = "_Thread_local int tf;\n_Thread_local int *tp = &tf;\nint main(void){ return tp != 0 ? 0 : 1; }\n";
    let (out, obj) = run_object_test_flags("d823-tls-address-refused", tls_addr, &["-std=gnu2x"]);
    assert!(
        !out.status.success() && !obj.exists(),
        "D823 已收 ⇒ 这一形要 rc!=0 且不落产物：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_file(&obj);
    let block_addr = "void f(void){ _Thread_local static int xf; static int *xp = &xf; (void)xp; }\nint main(void){ return 0; }\n";
    let (out2, obj2) =
        run_object_test_flags("d829-block-tls-address-refused", block_addr, &["-std=gnu2x"]);
    assert!(
        !out2.status.success() && !obj2.exists(),
        "D829 已收 ⇒ 那一形（块作用域 TLS 对象的地址）要 rc!=0 且不落产物：{}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(
        d823_dcc_first_error(&String::from_utf8_lossy(&out2.stderr)),
        Some((1, 61, "initializer element is not constant".to_string())),
        "D829 已收 ⇒ 落点在 `&xf` 那一枚的起点（同族的逐位对照在 `d829_*` 那两本）"
    );
    let _ = fs::remove_file(&obj2);

    // 🔴 `D824` **已由 `D824` 站收掉** ⇒ 这一枚本跟着改判：块作用域 `static _Thread_local`
    // 现在是一枚 `TLS` 符号、带初值落 `.tdata`（第 5 节），`.tdata` 长度按本枚宽度算。
    // 修前的脸（`OBJECT`@`.data`、`.tdata` 零长、三枚线程共用一枚）已由下面 `d824_*` 那两本反着钉住。
    let block_tls =
        "void f(void){ static _Thread_local int x = 5; (void)x; }\nint main(void){ return 0; }\n";
    let (out, obj) = run_object_test_flags("d824-block-tls-placement", block_tls, &["-std=gnu2x"]);
    assert!(out.status.success(), "D824 编译失败：{}", String::from_utf8_lossy(&out.stderr));
    let kinds = d822_sym_kinds(&obj);
    assert!(
        // mangled 形是 `.Lsl<N>_<func>_<name>`（全下划线）：点号形会让 objtool
        // 把 `.Lsl0` 当函数名去找父函数（内核 objtool 那一轮已改）。
        kinds
            .iter()
            .any(|(n, k, sec)| k == "TLS" && sec == "5" && n.ends_with("_x")),
        "D824 已收 ⇒ 块作用域 TLS 要成 `TLS`@`.tdata`（第 5 节）：{kinds:?}"
    );
    assert_eq!(
        d822_section_len(&obj, ".tdata").unwrap_or(0),
        4,
        "D824 已收 ⇒ `.tdata` 里那一枚 `int` 占 4 字节（gcc 同形也是 4）"
    );
    let _ = fs::remove_file(&obj);
}

fn d822_sym_kinds(obj: &std::path::Path) -> Vec<(String, String, String)> {
    let out = Command::new("readelf")
        .args(["-sW"])
        .arg(obj)
        .output()
        .expect("readelf -sW");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .skip(2)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 8 || (f[3] != "OBJECT" && f[3] != "TLS") {
                return None;
            }
            Some((f[7].to_string(), f[3].to_string(), f[6].to_string()))
        })
        .collect()
}

fn d823_gcc_first_error(stderr: &str) -> Option<(u32, u32, String)> {
    for line in stderr.lines() {
        if let Some(pos) = line.find(": error: ") {
            let head = &line[..pos];
            let parts: Vec<&str> = head.rsplit(':').collect();
            if parts.len() >= 3 {
                // rsplit 出来的顺序是 [列, 行, 路径]：搞反过一次，整列读空 ⇒ 尺当场自证坏了才好
                let (Ok(col), Ok(lin)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) else {
                    continue;
                };
                return Some((lin, col, ascii_quotes(line[pos + 9..].trim())));
            }
        }
    }
    None
}

fn d823_dcc_first_error(stderr: &str) -> Option<(u32, u32, String)> {
    let lines: Vec<&str> = stderr.lines().collect();
    for i in 0..lines.len() {
        if let Some(msg) = lines[i].strip_prefix("error[E1006]: ") {
            let mut lin = 0u32;
            let mut col = 0u32;
            if i + 1 < lines.len() {
                let nxt = lines[i + 1].trim();
                if let Some(arrow) = nxt.strip_prefix("--> ") {
                    let parts: Vec<&str> = arrow.rsplit(':').collect();
                    if parts.len() >= 3 {
                        lin = parts[1].parse().unwrap_or(0);
                        col = parts[0].parse().unwrap_or(0);
                    }
                }
            }
            return Some((lin, col, ascii_quotes(msg.trim())));
        }
    }
    None
}

#[test]
fn d823_tls_address_in_a_static_initializer_is_refused_exactly_like_gcc() {
    let forms: [(&str, &str); 12] = [
        ("scalar", "_Thread_local int ta; int *p = &ta;"),
        ("selftls", "_Thread_local int ta; _Thread_local int *p = &ta;"),
        ("decay", "_Thread_local int ta[4]; int *p = ta;"),
        ("addend", "_Thread_local int ta[4]; int *p = &ta[2];"),
        ("plus", "_Thread_local int ta; int *p = &ta + 1;"),
        ("castint", "_Thread_local int ta; long d = (long)&ta;"),
        ("voidptr", "_Thread_local int ta; void *v = &ta;"),
        ("threadspell", "__thread int tb; int *p = &tb;"),
        ("c23spell", "thread_local int tc; int *p = &tc;"),
        ("member", "_Thread_local int ta; struct W{int *q;} w = { &ta };"),
        ("twoelem", "_Thread_local int ta; int *tbl[2] = { &ta, &ta };"),
        ("selfaddr", "_Thread_local struct L{struct L *n;} l = { &l };"),
    ];
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    for (tag, src) in forms {
        let full = format!("{src}\nint main(void){{ return 0; }}\n");
        let csrc = dir.join(format!("dcc-d823-{tag}-{pid}.c"));
        fs::write(&csrc, &full).expect("write d823 source");
        let gobj = dir.join(format!("dcc-d823-{tag}-{pid}.gcc.o"));
        let g = host_gcc_command()
            .args(["-std=gnu2x", "-c", "-o"])
            .arg(&gobj)
            .arg(&csrc)
            .output()
            .expect("gcc -c");
        let gstderr = String::from_utf8_lossy(&g.stderr).to_string();
        let gfirst = d823_gcc_first_error(&gstderr);
        assert!(
            !g.status.success() && gfirst.is_some(),
            "d823 {tag}: gcc 那一侧要红且要有句子，尺坏了（rc={:?}）",
            g.status.code()
        );
        assert!(!gobj.exists(), "d823 {tag}: gcc 落了产物 ⇒ 这一形不是本站要收的那一枚");
        let (out, dobj) = run_object_test_flags(&format!("d823-{tag}"), &full, &["-std=gnu2x"]);
        let dstderr = String::from_utf8_lossy(&out.stderr).to_string();
        let dfound = d823_dcc_first_error(&dstderr);
        assert!(
            !out.status.success(),
            "d823 {tag}: 本站 rc=0 收了非法程序 ⇒ {}",
            dstderr.lines().next().unwrap_or("")
        );
        assert!(!dobj.exists(), "d823 {tag}: 本站仍落了产物");
        assert_eq!(
            dfound, gfirst,
            "d823 {tag}: 首错的 (行:列, 文本) 与 gcc 不同\n gcc: {gfirst:?}\n dcc: {dfound:?}"
        );
        fs::remove_file(&csrc).ok();
        fs::remove_file(&gobj).ok();
        fs::remove_file(&dobj).ok();
    }
}

#[test]
fn d823_accepted_addresses_still_work_and_run() {
    let src = r#"
#include <stdio.h>
int gcount = 3;
static int loc = 9;
extern int ext;
int ext = 11;
_Thread_local int *gp = &gcount;          // 非 TLS 对象的地址：🟢 D822 那一格
_Thread_local int *lp = &loc;
_Thread_local int *ep = &ext;
int *np = &gcount;
_Thread_local char *s = "hi";             // 字符串那一枚也是地址，但不是 TLS 的
_Thread_local struct T { int *p; long k; } tt = { &gcount, 5 };
void noop(void) { gcount += 0; }
_Thread_local void (*fp)(void) = noop;
int main(void) {
    fp();
    printf("%d %d %d %d %s %d %d\n", *gp, *lp, *ep, *np, s, (int)s[0], *tt.p);
    return 0;
}
"#;
    assert_eq!(run_gcc_cross_check("d823-accepted-addresses", src), 0);
}

#[test]
fn d827_symbolic_folded_bound_warns_and_still_emits_the_object() {
    let forms: [(&str, &str, u64); 6] = [
        ("cond", "int g; int arr[(long)&g ? 2 : 3];", 8),
        ("eqzero", "int g; int arr[(long)&g == 0 ? 2 : 3];", 12),
        ("nez", "int g; int arr[(long)&g != 0 ? 2 : 3];", 8),
        ("ulong", "int g; int arr[(unsigned long)&g ? 2 : 3];", 8),
        ("plus1", "int g; int arr[1 + ((long)&g ? 2 : 3)];", 12),
        ("twodim", "int g; int arr[3][(long)&g ? 2 : 3];", 24),
    ];
    for (tag, src, want) in forms {
        let full = format!("{src}\nint main(void){{ return 0; }}\n");
        let (out, obj) = run_object_test_flags(&format!("d827-{tag}"), &full, &["-std=gnu2x"]);
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            out.status.success() && obj.exists(),
            "D827 {tag}: 这一形 gcc 收（warning + 落产物），本站却拒了 ⇒ {stderr}"
        );
        assert_eq!(
            stderr.matches("variably modified").count(),
            1,
            "D827 {tag}: 那句只许一句 ⇒ {stderr}"
        );
        assert_eq!(d827_sym_size(&obj, "arr"), Some(want), "D827 {tag}: 宽度与 gcc 不同");
        fs::remove_file(&obj).ok();
    }
}

#[test]
fn d827_keeps_the_error_grade_forms_refused() {
    for (tag, src) in [
        ("addrasvalue", "int g; int arr[(long)&g];"),
        ("eqone", "int g; int arr[(long)&g == 1 ? 2 : 3];"),
        ("gt", "int g; int arr[(long)&g > 0 ? 2 : 3];"),
        ("externonly", "extern int ext; int arr[(long)&ext ? 2 : 3];"),
        ("readvalue", "int g; int arr[g ? 2 : 3];"),
    ] {
        let full = format!("{src}\nint main(void){{ return 0; }}\n");
        let (out, obj) = run_object_test_flags(&format!("d827-err-{tag}"), &full, &["-std=gnu2x"]);
        assert!(
            !out.status.success() && !obj.exists(),
            "D827 {tag}: 这一档不许降 ⇒ {}",
            String::from_utf8_lossy(&out.stderr)
        );
        fs::remove_file(&obj).ok();
    }
}

fn d827_sym_size(obj: &std::path::Path, name: &str) -> Option<u64> {
    let out = Command::new("readelf")
        .args(["-sW"])
        .arg(obj)
        .output()
        .expect("readelf -sW");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() > 7 && f[7] == name {
                f[2].parse::<u64>().ok()
            } else {
                None
            }
        })
        .next_back()
}

#[test]
fn d813_default_std_accepts_the_c23_spellings_like_the_host_gcc() {
    let forms: [(&str, &str); 5] = [
        ("thread-local-spelling", "thread_local int a; int u(void){ return a; }"),
        ("static-assert-one-arg", "static_assert(1); int main(void){ return 0; }"),
        (
            "static-assert-no-message",
            "static_assert(1 == 1, \"ok\"); int main(void){ return 0; }",
        ),
        ("auto-deduction", "auto x = 1; int main(void){ return x; }"),
        ("nullptr", "int *p = nullptr; int main(void){ return p != 0; }"),
    ];
    for (tag, src) in forms {
        let (out, obj) = run_object_test_flags(&format!("d813-default-{tag}"), src, &[]);
        assert!(
            out.status.success() && obj.exists(),
            "D813 {tag}: 默认档要像 gcc 15 那样收 ⇒ {}",
            String::from_utf8_lossy(&out.stderr)
        );
        fs::remove_file(&obj).ok();
        let (out11, obj11) =
            run_object_test_flags(&format!("d813-gnu11-{tag}"), src, &["-std=gnu11"]);
        if tag != "nullptr" {
            assert!(
                !out11.status.success() && !obj11.exists(),
                "D813 {tag}: 显式 -std=gnu11 那一支不许被带歪 ⇒ {}",
                String::from_utf8_lossy(&out11.stderr)
            );
        }
        fs::remove_file(&obj11).ok();
    }
}

#[test]
fn d721_implicit_int_is_a_named_error_like_the_host_gcc() {
    let forms: [(&str, &str, u32); 6] = [
        ("bare", "x; int main(void){ return 0; }", 1),
        ("const", "const c; int main(void){ return 0; }", 7),
        ("extern", "int g; extern x; int main(void){ return 0; }", 15),
        ("init", "y = 1; int main(void){ return y; }", 1),
        ("static", "static s; int main(void){ return 0; }", 8),
        ("star", "* p; int main(void){ return 0; }", 3),
    ];
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let legacy_severity = !host_gcc_is_15_or_newer();
    for (tag, src, col) in forms {
        let csrc = dir.join(format!("dcc-d721-{tag}-{pid}.c"));
        fs::write(&csrc, format!("{src}\n")).expect("write source");
        let gobj = dir.join(format!("dcc-d721-{tag}-{pid}.gcc.o"));
        let g = host_gcc_command()
            .args(["-std=gnu23", "-c", "-o"])
            .arg(&gobj)
            .arg(&csrc)
            .output()
            .expect("gcc -c");
        let gfirst = d823_gcc_first_error(String::from_utf8_lossy(&g.stderr).as_ref());
        if !legacy_severity {
            assert!(!g.status.success() && !gobj.exists(), "d721 {tag}: gcc 那一侧要红且不落产物");
        }
        let (out, dobj) = run_object_test_flags(&format!("d721-{tag}"), src, &["-std=gnu23"]);
        let dstderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            !out.status.success() && !dobj.exists(),
            "d721 {tag}: 本站 rc=0 收了非法程序 ⇒ {dstderr}"
        );
        let dfirst = d721_dcc_first_error(&dstderr, "E1152");
        if !legacy_severity {
            assert_eq!(dfirst, gfirst, "d721 {tag}: 首错的 (行:列, 文本) 与 gcc 不同\n gcc: {gfirst:?}\n dcc: {dfirst:?}\n stderr={dstderr}");
        }
        assert_eq!(
            dfirst.map(|(_, c, _)| c),
            Some(col),
            "d721 {tag}: 落点应在声明符名那一枚 token（列 {col}）"
        );
        fs::remove_file(&csrc).ok();
        fs::remove_file(&gobj).ok();
        fs::remove_file(&dobj).ok();
    }
}

#[test]
fn d721_signed_unsigned_and_permissive_still_compile() {
    for (tag, src, flags) in [
        ("signed", "signed s; int main(void){ return 0; }", "-std=gnu23"),
        ("unsigned", "unsigned u; int main(void){ return 0; }", "-std=gnu23"),
        ("permissive", "static x; int main(void){ return 0; }", "-std=gnu23"),
    ] {
        let full = format!("{src}\n");
        let mut args: Vec<&str> = vec![flags];
        if tag == "permissive" {
            args.push("-fpermissive");
        }
        let (out, obj) = run_object_test_flags(&format!("d721-good-{tag}"), &full, &args);
        assert!(
            out.status.success() && obj.exists(),
            "d721 {tag}: gcc 收的这一形本站要收 ⇒ {}",
            String::from_utf8_lossy(&out.stderr)
        );
        fs::remove_file(&obj).ok();
    }
}

fn d721_dcc_first_error(stderr: &str, code: &str) -> Option<(u32, u32, String)> {
    let lines: Vec<&str> = stderr.lines().collect();
    let head = format!("error[{code}]: ");
    for i in 0..lines.len() {
        if let Some(msg) = lines[i].strip_prefix(head.as_str()) {
            let (mut lin, mut col) = (0u32, 0u32);
            if i + 1 < lines.len() {
                if let Some(arrow) = lines[i + 1].trim().strip_prefix("--> ") {
                    let parts: Vec<&str> = arrow.rsplit(':').collect();
                    if parts.len() >= 3 {
                        lin = parts[1].parse().unwrap_or(0);
                        col = parts[0].parse().unwrap_or(0);
                    }
                }
            }
            return Some((lin, col, ascii_quotes(msg.trim())));
        }
    }
    None
}

#[test]
fn d829_block_thread_local_address_in_a_static_initializer_is_refused_like_gcc() {
    let forms: [(&str, &str); 7] = [
        (
            "scalar",
            "void f(void){ _Thread_local static int x; static int *p = &x; (void)p; }",
        ),
        (
            "agg",
            "void f(void){ _Thread_local static int x; static int *tbl[1] = { &x }; (void)tbl; }",
        ),
        (
            "init",
            "void f(void){ static _Thread_local int x = 5; static int *p = &x; (void)p; }",
        ),
        (
            "decay",
            "void f(void){ _Thread_local static int arr[4]; static int *p = arr; (void)p; }",
        ),
        (
            "plus",
            "void f(void){ _Thread_local static int x; static int *p = &x + 1; (void)p; }",
        ),
        (
            "castint",
            "void f(void){ _Thread_local static int x; static long d = (long)&x; (void)d; }",
        ),
        (
            "fileshadow",
            "int x; void f(void){ _Thread_local static int x; static int *p = &x; (void)p; }",
        ),
    ];
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    for (tag, src) in forms {
        let full = format!("{src}\nint main(void){{ return 0; }}\n");
        let csrc = dir.join(format!("dcc-d829-{tag}-{pid}.c"));
        fs::write(&csrc, &full).expect("write d829 source");
        let gobj = dir.join(format!("dcc-d829-{tag}-{pid}.gcc.o"));
        let g = host_gcc_command()
            .args(["-std=gnu2x", "-c", "-o"])
            .arg(&gobj)
            .arg(&csrc)
            .output()
            .expect("gcc -c");
        let gstderr = String::from_utf8_lossy(&g.stderr).to_string();
        let gfirst = d823_gcc_first_error(&gstderr);
        assert!(
            !g.status.success() && gfirst.is_some() && !gobj.exists(),
            "d829 {tag}: gcc 那一侧要红且不落产物（rc={:?}）",
            g.status.code()
        );
        let (out, dobj) = run_object_test_flags(&format!("d829-{tag}"), &full, &["-std=gnu2x"]);
        let dstderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            !out.status.success() && !dobj.exists(),
            "d829 {tag}: 本站 rc=0 收了非法程序 ⇒ {}",
            dstderr.lines().next().unwrap_or("")
        );
        assert_eq!(
            d823_dcc_first_error(&dstderr),
            gfirst,
            "d829 {tag}: 首错与 gcc 不同\n gcc: {gfirst:?}"
        );
        fs::remove_file(&csrc).ok();
        fs::remove_file(&gobj).ok();
        fs::remove_file(&dobj).ok();
    }
}

#[test]
fn d829_tls_names_do_not_leak_across_functions_and_the_real_program_still_runs() {
    let src = r#"
#include <stdio.h>
int x = 7;
void g(void) { _Thread_local static int x; x = 99; (void)x; }
void f(void) { static int *p = &x; printf("%d %d\n", *p, x); }
int main(void) { g(); f(); return 0; }
"#;
    assert_eq!(run_gcc_cross_check("d829-names-per-function", src), 0);
}

#[test]
fn d824_block_thread_local_lands_in_the_tls_sections() {
    let shapes: [(&str, &str, &str, &str, u64, u64); 8] = [
        ("init", "void f(void){ static _Thread_local int x = 5; (void)x; }", "TLS", "5", 4, 0),
        ("noinit", "void f(void){ static _Thread_local int x; (void)x; }", "TLS", "6", 0, 4),
        ("order", "void f(void){ _Thread_local static int x = 5; (void)x; }", "TLS", "5", 4, 0),
        ("threadkw", "void f(void){ static __thread int x = 5; (void)x; }", "TLS", "5", 4, 0),
        (
            "array",
            "void f(void){ static _Thread_local int arr[4] = {1,2,3,4}; (void)arr; }",
            "TLS",
            "5",
            16,
            0,
        ),
        (
            "sptr",
            "void f(void){ static _Thread_local char *s = \"hi\"; (void)s; }",
            "TLS",
            "5",
            8,
            0,
        ),
        (
            "nested",
            "void f(void){ static _Thread_local int x = 5; { static _Thread_local int y = 6; (void)y; } (void)x; }",
            "TLS",
            "5",
            8,
            0,
        ),
        (
            "plain-static",
            "void f(void){ static int x = 5; (void)x; }",
            "OBJECT",
            "3",
            0,
            0,
        ),
    ];
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    for (tag, body, want_kind, want_sec, want_td, want_tb) in shapes {
        let src = format!("{body}\nint main(void){{ return 0; }}\n");
        let (out, obj) = run_object_test_flags(&format!("d824-{tag}"), &src, &["-std=gnu2x"]);
        assert!(
            out.status.success(),
            "d824 {tag}: 本站编译失败 {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let kinds = d822_sym_kinds(&obj);
        assert!(
            kinds
                .iter()
                .any(|(_n, k, sec)| k == want_kind && sec == want_sec),
            "d824 {tag}: 符号种类/落节应为 {want_kind}@{want_sec}，实际 {kinds:?}"
        );
        assert_eq!(
            d822_section_len(&obj, ".tdata").unwrap_or(0),
            want_td,
            "d824 {tag}: .tdata 长度"
        );
        assert_eq!(d822_section_len(&obj, ".tbss").unwrap_or(0), want_tb, "d824 {tag}: .tbss 长度");
        // 交真 ld 那一档必须收（TLS 符号进 `.tbss`/`.tdata` 后重定位仍要自洽）
        let exe = dir.join(format!("dcc-d824-{tag}-{pid}.x"));
        let link = host_gcc_command()
            .args(["-no-pie", "-O0", "-w", "-pthread", "-o"])
            .arg(&exe)
            .arg(&obj)
            .output();
        assert!(link.expect("gcc link").status.success(), "d824 {tag}: 本站的 .o 交宿主 ld 被拒");
        let _ = fs::remove_file(&exe);
        let _ = fs::remove_file(&obj);
    }
}

#[test]
fn d824_block_thread_local_gives_each_thread_its_own_copy() {
    let cases: [(&str, &str, &str); 4] = [
        (
            "counter",
            r#"#include <stdio.h>
#include <pthread.h>
void *tf(void *a){ static _Thread_local int x = 0; x++; printf("%d\n", x); return 0; }
int main(void){ pthread_t t1,t2; pthread_create(&t1,0,tf,0); pthread_create(&t2,0,tf,0); tf(0);
  pthread_join(t1,0); pthread_join(t2,0); return 0; }
"#,
            "1\n1\n1\n",
        ),
        (
            "array",
            r#"#include <stdio.h>
#include <pthread.h>
void *tf(void *a){ static _Thread_local int arr[2] = {1,2}; arr[0]++; printf("%d %d\n", arr[0], arr[1]); return 0; }
int main(void){ pthread_t t1,t2; pthread_create(&t1,0,tf,0); pthread_create(&t2,0,tf,0); tf(0);
  pthread_join(t1,0); pthread_join(t2,0); return 0; }
"#,
            "2 2\n2 2\n2 2\n",
        ),
        (
            "zeroinit",
            r#"#include <stdio.h>
#include <pthread.h>
void *tf(void *a){ static _Thread_local int z; z++; printf("%d\n", z); return 0; }
int main(void){ pthread_t t1; pthread_create(&t1,0,tf,0); tf(0); pthread_join(t1,0); return 0; }
"#,
            "1\n1\n",
        ),
        (
            "sptr",
            r#"#include <stdio.h>
#include <pthread.h>
void *tf(void *a){ static _Thread_local char *s = "hi"; printf("%s %d\n", s, (int)s[0]); return 0; }
int main(void){ pthread_t t1; pthread_create(&t1,0,tf,0); tf(0); pthread_join(t1,0); return 0; }
"#,
            "hi 104\nhi 104\n",
        ),
    ];
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    for (tag, src, want) in cases {
        // 先证 gcc 那一侧就是 `want`（尺坏过一次：值尺不许只与本站自己比）
        let gsrc = dir.join(format!("dcc-d824v-{tag}-{pid}.c"));
        fs::write(&gsrc, src).expect("write gcc source");
        let gexe = dir.join(format!("dcc-d824v-{tag}-{pid}.gx"));
        let gbuild = host_gcc_command()
            .args(["-std=gnu2x", "-O0", "-w", "-pthread", "-o"])
            .arg(&gexe)
            .arg(&gsrc)
            .output();
        assert!(gbuild.expect("gcc build").status.success(), "d824 {tag}: gcc 编不过");
        let grun = Command::new(&gexe).output().expect("gcc run");
        assert_eq!(
            String::from_utf8_lossy(&grun.stdout),
            want,
            "d824 {tag}: gcc 那一侧的期望值变了（尺要重量）"
        );
        let (out, obj) = run_object_test_flags(&format!("d824v-{tag}"), src, &["-std=gnu2x"]);
        assert!(
            out.status.success(),
            "d824 {tag}: 本站编译失败 {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let dex = dir.join(format!("dcc-d824v-{tag}-{pid}.dx"));
        let dlink = host_gcc_command()
            .args(["-no-pie", "-O0", "-w", "-pthread", "-o"])
            .arg(&dex)
            .arg(&obj)
            .output();
        assert!(
            dlink.expect("gcc link").status.success(),
            "d824 {tag}: 本站的 .o 交宿主 ld 被拒"
        );
        let drun = Command::new(&dex).output().expect("run");
        assert_eq!(
            String::from_utf8_lossy(&drun.stdout),
            want,
            "d824 {tag}: 块作用域 TLS 没做到每线程一枚"
        );
        let _ = fs::remove_file(gsrc);
        let _ = fs::remove_file(gexe);
        let _ = fs::remove_file(obj);
        let _ = fs::remove_file(dex);
    }
}

#[test]
fn d838_old_style_parameter_sentences_match_the_host_gcc_side_by_side() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let legacy_severity = !host_gcc_is_15_or_newer();
    for (tag, src) in [
        ("def1", "int f(a) { return a; }"),
        ("def2", "int f(a, b) { return a + b; }"),
        ("static", "static int f(a) { return a; }"),
        ("decl", "int f(a, b);"),
        ("decl1", "int f(a);"),
        ("krfull", "void g(x) int x; { }"),
        ("krhalf", "void g(x, y) int x; { }"),
        ("nested", "int f(void){ int g2(a) { return a; } return 0; }"),
        ("good", "int f(int a, int b) { return a + b; }"),
    ] {
        for std in ["-std=gnu17", "-std=gnu23"] {
            let csrc = dir.join(format!("dcc-d838-{tag}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d838-{tag}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .args([std, "-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gstderr = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d838-{tag}-{std}"), src, &[std]);
            let dstderr = String::from_utf8_lossy(&out.stderr).to_string();
            let legacy_gap = legacy_severity
                && matches!(
                    tag,
                    "def1" | "def2" | "static" | "decl" | "decl1" | "krhalf" | "nested"
                );
            if legacy_gap {
                assert!(
                    !out.status.success() && !dobj.exists(),
                    "d838 {tag} {std}: GCC 15 基线仍要求 dcc 拒收\n gcc: {gstderr}\n dcc: {dstderr}"
                );
                assert!(
                    !d838_dcc_diags(&dstderr).is_empty(),
                    "d838 {tag} {std}: dcc 拒收但没交诊断\n{dstderr}"
                );
            } else {
                assert_eq!(
                    d838_gcc_diags(&gstderr),
                    d838_dcc_diags(&dstderr),
                    "d838 {tag} {std}: 两侧诊断整串不同\n gcc: {gstderr}\n dcc: {dstderr}"
                );
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d838 {tag} {std}: rc 档不同\n gcc: {gstderr}\n dcc: {dstderr}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d838 {tag} {std}: 产物在不在不同\n gcc: {gstderr}\n dcc: {dstderr}"
                );
            }
            fs::remove_file(&csrc).ok();
            fs::remove_file(&gobj).ok();
            fs::remove_file(&dobj).ok();
        }
    }
}

#[test]
fn d838_permissive_keeps_both_sentences_as_warnings() {
    for (tag, src, want) in [
        (
            "def",
            "int f(a) { return a; }",
            "warning[W0032]: type of ‘a’ defaults to ‘int’ [-Wimplicit-int]",
        ),
        (
            "decl",
            "int f(a, b);",
            "warning[W0033]: parameter names (without types) in function declaration \
             [-Wdeclaration-missing-parameter-type]",
        ),
    ] {
        let (out, obj) = run_object_test_flags(
            &format!("d838-perm-{tag}"),
            src,
            &["-std=gnu23", "-fpermissive"],
        );
        let s = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(out.status.success() && obj.exists(), "d838 {tag}: `-fpermissive` 要收 ⇒ {s}");
        assert!(s.contains(want), "d838 {tag}: 降档那句没出现 ⇒ {s}");
        fs::remove_file(&obj).ok();
    }
}

fn d838_gcc_diags(stderr: &str) -> Vec<(String, String, u32, u32)> {
    let mut out = vec![];
    for line in stderr.lines() {
        let l = line.trim_end();
        for kind in ["error", "warning", "note", "fatal"] {
            let pat = format!(": {kind}: ");
            if let Some(pos) = l.rfind(&pat) {
                let mut it = l[..pos].rsplit(':');
                let col: u32 = match it.next().and_then(|c| c.parse().ok()) {
                    Some(c) => c,
                    None => continue,
                };
                let lin: u32 = match it.next().and_then(|c| c.parse().ok()) {
                    Some(c) => c,
                    None => continue,
                };
                if it.next().is_none() {
                    continue;
                }
                out.push((kind.to_string(), ascii_quotes(l[pos + pat.len()..].trim()), lin, col));
                break;
            }
        }
    }
    out
}

fn d838_dcc_diags(stderr: &str) -> Vec<(String, String, u32, u32)> {
    let lines: Vec<&str> = stderr.lines().collect();
    let mut out = vec![];
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        let mut hit: Option<(String, String)> = None;
        for sev in ["error", "warning", "note"] {
            let open = format!("{sev}[");
            if let Some(rest) = t.strip_prefix(&open) {
                if let Some(pos) = rest.find("]: ") {
                    hit = Some((sev.to_string(), rest[pos + 3..].trim().to_string()));
                    break;
                }
            }
            if let Some(rest) = t.strip_prefix(&format!("{sev}: ")) {
                hit = Some((sev.to_string(), rest.trim().to_string()));
                break;
            }
        }
        if let Some((kind, msg)) = hit {
            let (lin, col) = match lines.get(i + 1).map(|l| l.trim()) {
                Some(arrow) if arrow.starts_with("--> ") => {
                    let parts: Vec<&str> = arrow[4..].rsplit(':').collect();
                    if parts.len() >= 3 {
                        (parts[1].parse().unwrap_or(0), parts[0].parse().unwrap_or(0))
                    } else {
                        (0, 0)
                    }
                },
                _ => (0, 0),
            };
            out.push((kind, ascii_quotes(&msg), lin, col));
        }
    }
    out
}

#[test]
fn d845_pointer_declarator_param_lists_match_the_host_gcc() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let legacy_severity = !host_gcc_is_15_or_newer();
    let all: [(&str, &str, bool); 16] = [
        ("f1", "int (*fp)(a);", true),
        ("f2", "int (*fp)(a, b);", true),
        ("f4", "void (*h)(x, y);", true),
        ("f6", "int (*fp[2])(a);", true),
        ("f7", "int f(int (*g)(a)) { return 0; }", true),
        ("f9", "void g(fp) int (*fp)(a); { }", true),
        ("f11", "typedef int F; F (*fp)(a);", true),
        ("f12", "int (*(*fp)(a))(void);", true),
        ("f22", "int (*g)(a) = 0;", true),
        ("f23", "int f(int (*h)(a)) { return 0; }", true),
        ("f8", "struct S { void (*op)(a); };", false),
        ("f10", "int (*fp)(a, int b);", false),
        ("g3", "int (*fp)(int a);", true),
        ("g5", "int (*fp)(void);", true),
        ("g20", "int *f(a) { return 0; }", true),
        ("g21", "char *f(x) char *x; { return x; }", true),
    ];
    for (tag, src, seq_same) in all {
        for std in ["-std=gnu17", "-std=gnu23"] {
            let csrc = dir.join(format!("dcc-d845-{tag}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d845-{tag}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .args([std, "-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gstderr = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d845-{tag}-{std}"), src, &[std]);
            let dstderr = String::from_utf8_lossy(&out.stderr).to_string();
            let legacy_gap = legacy_severity
                && matches!(
                    tag,
                    "f1" | "f2"
                        | "f4"
                        | "f6"
                        | "f7"
                        | "f9"
                        | "f11"
                        | "f12"
                        | "f22"
                        | "f23"
                        | "f8"
                        | "g20"
                );
            if legacy_gap {
                assert!(
                    !out.status.success() && !dobj.exists(),
                    "d845 {tag} {std}: GCC 15 基线仍要求 dcc 拒收\n gcc: {gstderr}\n dcc: {dstderr}"
                );
                assert!(
                    !d838_dcc_diags(&dstderr).is_empty(),
                    "d845 {tag} {std}: dcc 拒收但没交诊断\n{dstderr}"
                );
            } else {
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d845 {tag} {std}: rc 档不同\n gcc: {gstderr}\n dcc: {dstderr}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d845 {tag} {std}: 产物在不在不同\n gcc: {gstderr}\n dcc: {dstderr}"
                );
                if seq_same {
                    assert_eq!(
                        d838_gcc_diags(&gstderr),
                        d838_dcc_diags(&dstderr),
                        "d845 {tag} {std}: 两侧诊断整串不同\n gcc: {gstderr}\n dcc: {dstderr}"
                    );
                }
            }
            fs::remove_file(&csrc).ok();
            fs::remove_file(&gobj).ok();
            fs::remove_file(&dobj).ok();
        }
    }
}

#[test]
fn d846_permissive_keeps_unknown_type_as_an_error() {
    for src in [
        "int f(int a, b) { return a + b; }",
        "undef_t x;",
        "typedef int T; int f(T a, b) { return a; }",
    ] {
        for flags in [
            vec!["-std=gnu23"],
            vec!["-std=gnu23", "-fpermissive"],
            vec!["-std=gnu17"],
            vec!["-std=gnu17", "-fpermissive"],
        ] {
            let (out, obj) = run_object_test_flags(&format!("d846-{:x}", src.len()), src, &flags);
            let s = String::from_utf8_lossy(&out.stderr).to_string();
            assert!(
                !out.status.success() && !obj.exists(),
                "d846 {flags:?} {src}: 该拒且不落产物 ⇒ {s}"
            );
            assert!(s.contains("E0009"), "d846 {flags:?} {src}: 该由 E0009 答 ⇒ {s}");
            fs::remove_file(&obj).ok();
        }
    }
    // 反面：那一族 permerror 在 `-fpermissive` 下仍要降回 warning 且落产物（🟢 `D721`/`D838`/`D842`）
    for (tag, src) in [
        ("implicit-int", "int f(a) { return a; }"),
        ("param-names", "int f(a, b);"),
        ("object-implicit", "static x;"),
    ] {
        let (out, obj) = run_object_test_flags(
            &format!("d846-good-{tag}"),
            src,
            &["-std=gnu23", "-fpermissive"],
        );
        let s = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            out.status.success() && obj.exists(),
            "d846 {tag}: `-fpermissive` 该收的这一形本站要收 ⇒ {s}"
        );
        fs::remove_file(&obj).ok();
    }
}

#[test]
fn d849_paired_identifier_params_are_refused_like_the_host_gcc() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    for (tag, src, col) in [
        ("def", "int f(undef_t a) { return 0; }", 7u32),
        ("decl", "int f(undef_t a);", 7),
        ("pair", "int f(a b) { return 0; }", 7),
        ("mixed", "int f(undef_t a, int b) { return 0; }", 7),
        ("tail", "int f(undef_t a, b) { return 0; }", 7),
    ] {
        for flags in [
            vec!["-std=gnu23"],
            vec!["-std=gnu17"],
            vec!["-std=gnu23", "-fpermissive"],
        ] {
            let csrc = dir.join(format!("dcc-d849-{tag}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d849-{tag}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .args(flags.iter().map(|s| s.to_string()).collect::<Vec<_>>())
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d849-{tag}"), src, &flags);
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            assert_eq!(
                g.status.success(),
                out.status.success(),
                "d849 {tag} {flags:?}: rc 档不同\\n gcc: {gs}\\n dcc: {ds}"
            );
            assert_eq!(
                gobj.exists(),
                dobj.exists(),
                "d849 {tag} {flags:?}: 产物在不在不同\\n gcc: {gs}\\n dcc: {ds}"
            );
            let gfirst = d823_gcc_first_error(&gs);
            let dfirst = d721_dcc_first_error(&ds, "E0009");
            assert_eq!(
                dfirst.as_ref().map(|(l, c, _)| (*l, *c)),
                gfirst.as_ref().map(|(l, c, _)| (*l, *c)),
                "d849 {tag} {flags:?}: 首错落点不同 ⇒ gcc {gfirst:?} / dcc {dfirst:?}"
            );
            assert_eq!(dfirst.as_ref().map(|(_, c, _)| *c), Some(col), "d849 {tag} 列应在 {col}");
            fs::remove_file(&csrc).ok();
            fs::remove_file(&gobj).ok();
            fs::remove_file(&dobj).ok();
        }
    }
}

#[test]
fn d805_implicit_function_declaration_matches_the_host_gcc() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let legacy_severity = !host_gcc_is_15_or_newer();
    // 第四枚位 = 这一形能不能比 `rc`/产物。`chain` 那一形原来因为 🔴 `D851`（本站不拒非可调用的
    // 被调用者）连 `rc` 都差一档；那一格落地后实测四组旗都 `rc=1` 且两侧都不落产物 ⇒ `rc` 现在能比，
    // 只有句串还不能比（⚪ 中止顺序那一格：`-std=gnu23`/`gnu11`/`gnu17` 三档本站的 `E0017` 先中止、
    // gcc 还多一句 `called object …`；`-fpermissive` 那一档两侧都是两句）。
    let all: [(&str, &str, bool, bool); 11] = [
        ("value", "int main(void){ return undef_fn(1); }", true, true),
        ("noargs", "int main(void){ return undef_fn(); }", true, true),
        ("stmt", "int main(void){ undef_fn(1); return 0; }", true, true),
        ("two", "int main(void){ return undef_fn(1) + second_fn(2); }", true, true),
        ("dup", "int main(void){ undef_fn(1); return undef_fn(2); }", false, true),
        (
            "declfirst",
            "int f(int a){ return a; } int main(void){ return f(1); }",
            true,
            true,
        ),
        (
            "latedef",
            "int main(void){ return g(1); } int g(int a){ return a; }",
            true,
            true,
        ),
        ("assign", "int main(void){ long q = undef_fn(1); return 0; }", true, true),
        ("chain", "int main(void){ return undef_fn(1)(\"x\"); }", false, true),
        ("bound", "int main(void){ int arr[undef_fn(1)]; return 0; }", true, true),
        (
            "secondfn",
            "int main(void){ return 0; } void h(void){ undef_fn(1); }",
            true,
            true,
        ),
    ];
    for (tag, src, seq_same, rc_same) in all {
        for flags in [
            vec!["-std=gnu23"],
            vec!["-std=gnu17"],
            vec!["-std=gnu11"],
            vec!["-std=gnu23", "-fpermissive"],
        ] {
            let csrc = dir.join(format!("dcc-d805-{tag}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d805-{tag}-{pid}.gcc.o"));
            let mut g = host_gcc_command();
            g.args(flags.iter().map(|s| s.to_string()).collect::<Vec<_>>());
            if legacy_severity && !flags.contains(&"-fpermissive") {
                g.args(["-Werror=implicit-function-declaration"]);
            }
            let g = g
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d805-{tag}-{flags:?}"), src, &flags);
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            if rc_same {
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d805 {tag} {flags:?}: rc 档不同\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d805 {tag} {flags:?}: 产物在不在不同\n gcc: {gs}\n dcc: {ds}"
                );
            }
            let legacy_implicit = legacy_severity
                && !flags.contains(&"-fpermissive")
                && matches!(
                    tag,
                    "value"
                        | "noargs"
                        | "stmt"
                        | "two"
                        | "assign"
                        | "bound"
                        | "secondfn"
                        | "latedef"
                );
            if seq_same && !legacy_implicit {
                assert_eq!(
                    d838_gcc_diags(&gs),
                    d838_dcc_diags(&ds),
                    "d805 {tag} {flags:?}: 两侧诊断整串不同\n gcc: {gs}\n dcc: {ds}"
                );
            }
            fs::remove_file(&csrc).ok();
            fs::remove_file(&gobj).ok();
            fs::remove_file(&dobj).ok();
        }
    }
}

fn d851_drop_notes(v: Vec<(String, String, u32, u32)>) -> Vec<(String, String, u32, u32)> {
    v.into_iter()
        .filter(|(kind, _, _, _)| kind != "note")
        .collect()
}

#[test]
fn d851_called_object_sentences_match_the_host_gcc_side_by_side() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let legacy_severity = !host_gcc_is_15_or_newer();
    let forms: [(&str, &str); 26] = [
        ("P1", "int main(void){ int x; return x(1); }"),
        ("P2", "int main(void){ char *s; return s(1); }"),
        ("P3", "int main(void){ int arr[2]; return arr(0); }"),
        ("P4", "int f(void){ return 1; } int main(void){ return f()(2); }"),
        ("P5", "int main(void){ return 0; } int h(void){ return undef_fn(1)(\"x\"); }"),
        ("P6", "void (*fp)(void); int main(void){ fp(); return 0; }"),
        ("P7", "int (*g)(int); int main(void){ return g(1); }"),
        ("P8", "int f(int a){ return a; } int main(void){ return f(1); }"),
        ("P9", "int main(void){ double d; d(1); return 0; }"),
        ("P10", "struct S { int a; }; int main(void){ struct S s; s(1); return 0; }"),
        ("P11", "int main(void){ int x = 0; x(1); x(2); return 0; }"),
        ("P12", "int main(void){ return (3)(1); }"),
        ("P13", "typedef int T; int main(void){ T t; return t(1); }"),
        ("P14", "int f(void); int main(void){ return f()(2); }"),
        ("P15", "int main(void){ int x; typeof(x) y; y(1); return 0; }"),
        ("Q1", "int main(void){ void *p; return p(1); }"),
        ("Q2", "void (*tab[2])(void); int main(void){ tab[0](); return 0; }"),
        ("Q3", "int f(void){return 1;} int main(void){ return ((int(*)(void))f)(); }"),
        ("Q4", "struct S { int a; }; int main(void){ struct S s; return s.a(1); }"),
        ("Q5", "int main(void){ return __builtin_abs(-1); }"),
        ("Q6", "typedef int FT(int); FT *fp; int main(void){ return fp(1); }"),
        ("R1", "int main(void){ return undef_fn(1); }"),
        ("R2", "int g(void){return 1;} int h(void){ return g()(2)(\"y\"); }"),
        ("R3", "int g(void){return 1;} int h(void){ return g()(2)(\"y\")(\"z\"); }"),
        ("R4", "int main(void){ int x; return x(1)(2); }"),
        ("R5", "int main(void){ return undef_fn(1)(\"x\"); }"),
    ];
    for (tag, src) in forms {
        for flags in [
            vec!["-std=gnu23"],
            vec!["-std=gnu89"],
            vec!["-std=gnu23", "-fpermissive"],
        ] {
            let csrc = dir.join(format!("dcc-d851-{tag}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d851-{tag}-{pid}.gcc.o"));
            let mut g = host_gcc_command();
            g.args(&flags);
            if legacy_severity && flags.len() == 1 && flags[0] == "-std=gnu23" {
                g.args(["-Werror=implicit-function-declaration"]);
            }
            let g = g
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d851-{tag}-{flags:?}"), src, &flags);
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            assert_eq!(
                g.status.success(),
                out.status.success(),
                "d851 {tag} {flags:?}: rc 档不同\n gcc: {gs}\n dcc: {ds}"
            );
            assert_eq!(
                gobj.exists(),
                dobj.exists(),
                "d851 {tag} {flags:?}: 产物在不在不同\n gcc: {gs}\n dcc: {ds}"
            );
            let aborted_first = !flags.contains(&"-fpermissive")
                && flags.contains(&"-std=gnu23")
                && matches!(tag, "P5" | "R5");
            let legacy_implicit =
                legacy_severity && flags.len() == 1 && flags[0] == "-std=gnu23" && tag == "R1";
            if !aborted_first && !legacy_implicit {
                let gv = d851_drop_notes(d838_gcc_diags(&gs));
                let dv = d838_dcc_diags(&ds);
                if tag == "P12" {
                    let gt: Vec<String> = gv.iter().map(|(_, m, _, _)| m.clone()).collect();
                    let dt: Vec<String> = dv.iter().map(|(_, m, _, _)| m.clone()).collect();
                    assert_eq!(gt, dt, "d851 {tag} {flags:?}: 句串不同\n gcc: {gs}\n dcc: {ds}");
                } else {
                    assert_eq!(
                        gv, dv,
                        "d851 {tag} {flags:?}: 两侧诊断整串不同\n gcc: {gs}\n dcc: {ds}"
                    );
                }
            }
            fs::remove_file(&csrc).ok();
            fs::remove_file(&gobj).ok();
            fs::remove_file(&dobj).ok();
        }
    }
}

#[test]
fn d742_value_position_identifier_is_refused_like_the_host_gcc() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: [(&str, &str, bool, bool); 35] = [
        ("B1", "int arr[(1,2)];", true, true),                 // SAME
        ("A1", "int k = 2; int v = k;", true, true),           // SAME
        ("A2", "int k = 2; int v = k + 1;", true, false),      // COL-DIFF
        ("A3", "int k = 2; int v = (int) k;", true, true),     // SAME
        ("A4", "int k = 2; int arr[1] = { k };", true, false), // COL-DIFF
        ("A5", "extern int e; int v = e;", true, true),        // SAME
        ("A6", "static int s; int v = s;", true, true),        // SAME
        ("A7", "int k = 2; int v = { k };", true, false),      // COL-DIFF
        ("A8", "const int k = 1; int v = k;", true, true),     // SAME
        ("A9", "static const int k = 1; int v = k;", true, true), // SAME
        ("A10", "int k = 2; int v = k ? 3 : 4;", true, false), // COL-DIFF
        ("A11", "int k = 2; int arr[2] = { 0, k };", true, false), // COL-DIFF
        ("A12", "int k = 2; int v = -k;", true, true),         // SAME
        ("X1", r#"int f(void); int v = f;"#, false, false), // rc 也不许比：那一格归 ⚪ D737 + 🔴 D740
        ("X2", "int g; int *p = &g;", true, true),          // SAME
        ("X3", "int arr[4]; int *p = arr;", true, true),    // SAME
        ("X4", "enum { N = 5 }; int v = N;", true, true),   // SAME
        ("X5", "int v = sizeof(int);", true, true),         // SAME
        ("X6", r#"const char *s = "xy";"#, true, true),     // SAME
        ("X7", "static int q = 1; static int r = q;", true, true), // SAME
        ("X8", "int v = (int){2};", true, true),            // SAME
        ("C1", "struct S { int f; } s; int v = s.f;", true, true), // SAME
        ("C2", "int arr[4]; int v = arr[1];", true, true),  // SAME
        ("C3", "int k = 2; int *p = &k; int v = *p;", true, true), // SAME
        ("C4", "int k = 2; int v = k, w = k;", true, true), // SAME
        ("C5", "int k = 2; int arr[2] = { k, k };", false, false), // 少一句：归 ⚪ D855
        ("C6", "int k = 2; static int v = k;", true, true), // SAME
        ("C7", "int k = 2; int v = k << 1;", true, false),  // COL-DIFF
        ("C8", r#"int k = 2; char *s = "a" + k;"#, true, false), // COL-DIFF
        ("C9", "const int k = 1; int arr[k]; int v = 3;", true, true), // SAME
        ("C10", "int k = 2; struct T { int a; } t = { k };", true, false), // COL-DIFF
        ("C11", "extern int e; int *p = &e; int v = e;", true, true), // SAME
        ("C12", "int k = 2; long v = (long) k;", true, true), // SAME
        ("C13", "int f(void); int v = f();", true, true),   // SAME
        ("C14", "int k = 2; _Alignas(k) int v;", true, true), // SAME
    ];
    for (tag, src, text_ok, pos_ok) in forms {
        let csrc = dir.join(format!("dcc-d742-{tag}-{pid}.c"));
        fs::write(&csrc, format!("{src}\n")).expect("write source");
        let gobj = dir.join(format!("dcc-d742-{tag}-{pid}.gcc.o"));
        let g = host_gcc_command()
            .args(["-std=gnu23", "-c"])
            .arg(&csrc)
            .arg("-o")
            .arg(&gobj)
            .output()
            .expect("gcc -c");
        let gs = String::from_utf8_lossy(&g.stderr).to_string();
        let (out, dobj) = run_object_test_flags(&format!("d742-{tag}"), src, &["-std=gnu23"]);
        let ds = String::from_utf8_lossy(&out.stderr).to_string();
        if tag != "X1" {
            assert_eq!(
                g.status.success(),
                out.status.success(),
                "d742 {tag}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            assert_eq!(
                gobj.exists(),
                dobj.exists(),
                "d742 {tag}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
        }
        if text_ok {
            let gv: Vec<String> = d838_gcc_diags(&gs)
                .into_iter()
                .filter(|(k, _, _, _)| k != "note")
                .map(|(_, m, _, _)| m)
                .collect();
            let dv: Vec<String> = d838_dcc_diags(&ds)
                .into_iter()
                .map(|(_, m, _, _)| m)
                .collect();
            if pos_ok {
                let gfull: Vec<(String, String, u32, u32)> = d838_gcc_diags(&gs)
                    .into_iter()
                    .filter(|(k, _, _, _)| k != "note")
                    .collect();
                assert_eq!(
                    gfull,
                    d838_dcc_diags(&ds),
                    "d742 {tag}: 两侧诊断整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
            } else {
                assert_eq!(
                    gv, dv,
                    "d742 {tag}: 句串不同（列那一格归 ⚪ D741）\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
            }
        }
        fs::remove_file(&csrc).ok();
        fs::remove_file(&gobj).ok();
        fs::remove_file(&dobj).ok();
    }
}

#[test]
fn d742_block_scope_static_initializers_match_the_host_gcc() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: [(&str, &str, bool, bool, bool); 22] = [
        ("R1", "void f(void){ static int g; static int h = g; }", true, true, true), // SAME
        ("R2", "void f(void){ int g; static int h = g; }", true, true, true),        // SAME
        ("R3", "void f(void){ extern int e; static int h = e; }", true, true, true), // SAME
        ("R4", "int g; void f(void){ static int h = g; }", true, true, true),        // SAME
        (
            "R5",
            "void f(void){ static int g = 5; static int h = g + 1; }",
            true,
            true,
            false,
        ), // COL-DIFF
        ("R6", "void f(void){ static int g; static int h = -g; }", true, true, true), // SAME
        ("R7", "void f(void){ static int g; static long h = (long)g; }", true, true, true), // SAME
        (
            "R8",
            "void f(void){ static int g; static int arr[2] = { g, 1 }; }",
            true,
            true,
            false,
        ), // COL-DIFF + 少一枚 note
        ("R9", "void f(int p){ static int h = p; }", true, true, true),              // SAME
        (
            "R10",
            "const int k = 1; void f(void){ int k; static int h = k; }",
            true,
            true,
            true,
        ), // SAME
        (
            "R11",
            "int g; void f(void){ static int h = g; static int *p = &g; }",
            true,
            true,
            true,
        ), // SAME
        (
            "R12",
            "_Thread_local int ta; void f(void){ static int *tbl[2] = { &ta, 0 }; }",
            true,
            true,
            true,
        ), // 只差一枚 note
        ("R14", "void f(void){ int a[4]; static int h = a[0]; }", true, true, true), // SAME
        ("E1", "void f(void){ static int h = 5; }", true, true, true),               // SAME
        ("E2", "enum { E = 3 }; void f(void){ static int h = E; }", true, true, true), // SAME
        (
            "E3",
            "void f(void){ static const int k = 1; static int h = k; }",
            true,
            true,
            true,
        ), // SAME
        ("E4", "int g; void f(void){ static int *p = &g; }", true, true, true),      // SAME
        (
            "E5",
            "int f2(void); void f(void){ static int (*fp)(void) = f2; }",
            true,
            true,
            true,
        ), // SAME
        (
            "E6",
            "void f(void){ static int arr[4]; static int *p = arr; }",
            true,
            true,
            true,
        ), // SAME
        ("E7", "constexpr int c = 7; void f(void){ static int h = c; }", true, true, true), // 只在 gnu23 比
        ("E8", "void f(void){ static int h = (int){2}; }", true, true, true),               // SAME
        ("E9", "void f(void){ static int h; static int *p = &h; }", true, true, true),      // SAME
    ];
    for (tag, src, rc_ok, text_ok, pos_ok) in forms {
        for std in ["-std=gnu23", "-std=gnu89"] {
            if tag == "E7" && std == "-std=gnu89" {
                continue; // 关键字档位那一格归 🔴 D806
            }
            let csrc = dir.join(format!("dcc-d742blk-{tag}-{std}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d742blk-{tag}-{std}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .arg(std)
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d742blk-{tag}-{std}"), src, &[std]);
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            if rc_ok {
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d742blk {tag} {std}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d742blk {tag} {std}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
            }
            if text_ok {
                let gv: Vec<String> = d838_gcc_diags(&gs)
                    .into_iter()
                    .filter(|(k, _, _, _)| k != "note")
                    .map(|(_, m, _, _)| m)
                    .collect();
                let dv: Vec<String> = d838_dcc_diags(&ds)
                    .into_iter()
                    .map(|(_, m, _, _)| m)
                    .collect();
                if pos_ok {
                    let gfull: Vec<(String, String, u32, u32)> = d838_gcc_diags(&gs)
                        .into_iter()
                        .filter(|(k, _, _, _)| k != "note")
                        .collect();
                    assert_eq!(
                        gfull,
                        d838_dcc_diags(&ds),
                        "d742blk {tag} {std}: 两侧诊断整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                } else {
                    assert_eq!(
                        gv, dv,
                        "d742blk {tag} {std}: 句串不同（列那一格归 ⚪ D741）\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                }
            }
            fs::remove_file(&csrc).ok();
            fs::remove_file(&gobj).ok();
            fs::remove_file(&dobj).ok();
        }
    }
    // `R13`（`int f2(void); void f(void){ static int h = f2; }`）两档三面都差：gcc 交
    // `initialization of ‘int’ from ‘int (*)(void)’ makes integer from pointer…` +
    // `initializer element is not computable at load time`、`rc=1` 不落产物；本站 `rc=0` 落产物 ⇒
    // 那一格早已分过户头（⚪ `D737` + 🔴 `D740`：函数名吃进 `int` 的隐式转换那一族，
    // 与文件作用域的 `X1` 同一族，与「取值位不是常量」不同轴）⇒ 这里只把**当前实测**钉成档，别冒充已修。
    for std in ["-std=gnu23", "-std=gnu89"] {
        let (out, dobj) = run_object_test_flags(
            &format!("d742blk-R13-pin-{std}"),
            "int f2(void); void f(void){ static int h = f2; }",
            &[std],
        );
        let ds = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            out.status.success(),
            "d742blk R13 {std}: 本站 rc 变了 ⇒ 那一格（🔴 D740）若已修，把这枚钉档一起摘掉\n{ds}"
        );
        // 改钉留痕（赋值的 `ic_assign`/`ic_init` 收口那一轮）：本站不再零句 ——
        // 现在交的正是宿主那一句 `-Wint-conversion`（`W1211`）。仍然差的那一半是
        // gcc 多出的 `initializer element is not computable at load time`（🔴 D740 未修），
        // 所以这里钉「只交那一枚 warning」，不冒充整串已对齐。
        let dd = d838_dcc_diags(&ds);
        assert_eq!(
            dd.len(),
            1,
            "d742blk R13 {std}: 本站在这一形上只该交 `-Wint-conversion` 那一句\n{ds}"
        );
        assert!(
            dd[0].1.contains("makes integer from pointer"),
            "d742blk R13 {std}: 交的不是宿主那一句\n{ds}"
        );
        fs::remove_file(&dobj).ok();
    }
}

#[test]
fn d828_undeclared_identifiers_match_the_host_gcc_three_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("R1", "int f(void){ return zz; }"),              // SAME × 三档
        ("R2", "int f(void){ return zz + yy; }"),         // SAME × 三档
        ("R3", "void f(void){ int y = zz; (void)y; }"),   // SAME × 三档
        ("R4", "void f(void){ zz = 5; }"),                // SAME × 三档
        ("R5", "int f(void){ return sizeof zz; }"),       // SAME × 三档
        ("R6", "int f(void){ return (int) zz; }"),        // SAME × 三档
        ("R7", "int f(void){ return unknowntable[0]; }"), // SAME × 三档
        ("R8", "void f(void){ int a[zz]; (void)a; }"),    // SAME × 三档
        ("R9", "int f(void){ return zz ? 1 : 2; }"),      // SAME × 三档
        ("R12", "void f(void){ int arr[2]; arr[zz] = 1; }"), // SAME × 三档
        ("R14", "int *q = &zz;"),                         // SAME × 三档
        ("R15", "int g = zz;"),                           // SAME × 三档
        ("R16", "int *r = &g2; int g2;"),                 // SAME × 三档
        ("R17", "int v = zz; int f(void){ return v; }"),  // SAME × 三档
        ("R18", "enum { E = zz };"),                      // SAME × 三档
        (
            "R21",
            "void gx(void){ _Thread_local static int x; } void f(void){ static int *p = &x; }",
        ), // SAME × 三档
        ("R22", "int f(void){ return (int[]){zz}[0]; }"), // SAME × 三档
        ("R23", "struct S { int a; } s = { zz };"),       // SAME × 三档
        ("R24", "int f(void){ int i = zz; return i; }"),  // SAME × 三档
        ("X1", "void f(void){ zz(1); }"),                 // SAME × 三档
        ("X2", "int f(void){ return unknownfn(); }"),     // SAME × 三档
        ("E1", "typedef int T; T f(void){ T x = 1; return x; }"), // SAME × 三档
        ("E2", "struct S { int a; }; struct S s = {1}; int f(void){ return s.a; }"), // SAME × 三档
        ("E3", "enum Color { RED }; int f(void){ return RED; }"), // SAME × 三档
        ("E4", "int f(void){ goto done; done: return 1; }"), // SAME × 三档
        ("E5", "int f(int x){ return x; }"),              // SAME × 三档
        ("E6", "static int s = 1; int f(void){ return s; }"), // SAME × 三档
        ("E7", "extern int e; int *p = &e;"),             // SAME × 三档
        ("E8", "void f(void){ const char *s = __func__; (void)s; }"), // SAME × 三档
        ("E9", "int f(void){ return __builtin_abs(-1); }"), // SAME × 三档
        ("E10", "int f(void){ typeof(int) x = 1; return x; }"), // SAME × 三档
        ("E11", "int g; void f(void){ int g; (void)g; return; }"), // SAME × 三档
        ("E12", "int arr[3]; int f(void){ return arr[1]; }"), // SAME × 三档
        ("E13", "int f(void){ return __LINE__ > 0; }"),   // SAME × 三档
        ("E14", "union U { int i; }; int f(void){ union U u; u.i = 2; return u.i; }"), // SAME × 三档
        ("E15", "_Thread_local int t; int *p = &t; int f(void){ return t; }"), // SAME × 三档
        ("E16", "int f(void){ int i; for (i = 0; i < 3; i++) {} return i; }"), // SAME × 三档
        ("E17", "void f(void) __attribute__((weak)); void f(void){ }"),        // SAME × 三档
        ("E18", "int main(void){ return 0; }"),                                // SAME × 三档
        ("E19", "void f(void){ switch(1){ case 1: break; default: break; } }"), // SAME × 三档
        ("E20", "int f(void){ return sizeof(long); }"),                        // SAME × 三档
        ("E21", "void f(void){ int a; int *b = &a; *b = 1; return; }"),        // SAME × 三档
        ("E22", "__int128 x; int f(void){ return 1; }"),                       // SAME × 三档
        ("E23", r#"__asm__("nop"); int f(void){ return 1; }"#),                // SAME × 三档
        ("E24", "int f(void){ extern int q; return q; }"),                     // SAME × 三档
        ("E25", "struct S { int a, b; } ss; int f(void){ return ss.b; }"),     // SAME × 三档
        ("E26", "int f(void){ return __atomic_load_n(&(int){1}, 0); }"),       // SAME × 三档
        ("E27", "void f(void){ __sync_synchronize(); }"),                      // SAME × 三档
        ("E28", "int f(void){ static int s; return s; }"),                     // SAME × 三档
        ("E29", "int f(void){ int arr[2][3]; return arr[1][2]; }"),            // SAME × 三档
        ("E30", "struct S { int a; }; int f(void){ struct S s; return s.a; }"), // SAME × 三档
        ("N1", "int f(void){ return zz + zz; }"),                              // SAME × 三档
        ("N2", "int f(void){ return zz; } int g(void){ return zz; }"),         // SAME × 三档
        ("N3", "int v1 = zz; int v2 = zz;"),                                   // SAME × 三档
        ("N4", "int v1 = zz; int v2 = yy;"),                                   // SAME × 三档
        ("N5", "int f(void){ return zz; } int g(void){ return yy; }"),         // SAME × 三档
        ("N6", "void f(void){ goto lab2; lab2: return; }"),                    // SAME × 三档
        ("N8", "int f(void){ return zz + zz + yy; }"),                         // SAME × 三档
        ("N10", "int f(void){ return (zz ? 1 : zz); }"),                       // SAME × 三档
        ("N11", "void f(void){ int zz; return; } int g(void){ return zz; }"),  // SAME × 三档
        ("N12", "int f(void){ return arr[zz]; } int arr[4];"),                 // SAME × 三档
        ("N13", "int arr[4]; int f(void){ return arr[zz]; }"),                 // SAME × 三档
        ("N14", "void f(void){ int a[zz]; }"),                                 // SAME × 三档
        ("N16", "int v = (int) unknown_type;"),                                // SAME × 三档
        ("N17", "void f(void){ zz; }"),                                        // SAME × 三档
        ("N18", "int f(void){ return -zz; }"),                                 // SAME × 三档
        ("N19", "int f(void){ return zz++; }"),                                // SAME × 三档
        ("N20", "void f(void){ zz++; }"),                                      // SAME × 三档
        ("N21", "int f(void){ return 1 + 2 * zz; }"),                          // SAME × 三档
        ("N23", "int v = zz, w = yy;"),                                        // SAME × 三档
        ("N24", "typedef int T; T f(void){ T x = zz; return x; }"),            // SAME × 三档
        ("N26", "void f(void){ switch(zz){ case 1: break; } }"),               // SAME × 三档
        ("N27", "int f(void){ return &(int){zz}; }"),                          // SAME × 三档
        ("N29", "int f(void){ return __builtin_expect(zz, 0); }"),             // SAME × 三档
        ("N31", "int v1 = zz; int v2 = zz; int f(void){ return zz; }"),        // SAME × 三档
        (
            "N32",
            "int f(void){ return zz; } int g(void){ return zz; } int h(void){ return zz; }",
        ), // SAME × 三档
        ("N33", "void f(void){ extern int q; q = 1; }"),                       // SAME × 三档
        ("N34", "void f(void){ static int s; s = 1; } int g(void){ return s; }"), // SAME × 三档
        ("N35", "int f(void){ return zz + zz + yy + zz; }"),                   // SAME × 三档
        ("N36", "int arr[4]; int f(void){ return arr[zz] + arr[yy]; }"),       // SAME × 三档
        ("N37", "void f(void){ goto a; goto b; goto a; a: b: return; }"),      // SAME × 三档
        ("N39", "int v = 1; int f(void){ return v + zz; }"),                   // SAME × 三档
        ("N41", "int f(void){ return zz; } int v = zz;"),                      // SAME × 三档
        ("N42", "void f(void){ g2 = x; int x; (void)g2; } int g2;"),           // SAME × 三档
        ("N43", "void f(void){ { int x; } x = 1; }"),                          // SAME × 三档
        ("N44", "int v = zz; int f(void){ return zz; } int g(void){ return yy; }"), // SAME × 三档
        ("N46", "struct S {int a;}; int v = S;"),                              // SAME × 三档
        ("N47", "enum E2 { A1 }; int v = E2;"),                                // SAME × 三档
        ("N51", "int f(void){ a: return 1; return a; }"),                      // SAME × 三档
        ("N52", "int f(void){ int x = 1; { int y = x; } return y; }"),         // SAME × 三档
        ("N53", "void f(void){ int x; { x = 1; int y; } y = 2; }"),            // SAME × 三档
        ("N54", "int v = T2; typedef int T2;"),                                // SAME × 三档
        ("N55", "struct Q { int m; }; int f(void){ struct Q q; return q.m; }"), // SAME × 三档
        ("N56", "int f(void){ return 1 + sizeof zz; }"),                       // SAME × 三档
        ("N57", "void f(void){ int arr[2]; arr[zz2] = 1; arr[zz2] = 2; }"),    // SAME × 三档
        ("N58", "int h(void){ return zz; } int f(void){ return zz; }"),        // SAME × 三档
        (
            "N59",
            "int v = zz; int w = zz; int f(void){ return zz; } int g(void){ return zz; }",
        ), // SAME × 三档
        ("M1", "_Bool f(void){ return true; }"),                               // SAME × 三档
        ("M3", "int f(void){ int n; switch(n){ case 1: { int m = 2; } return m; } }"), // SAME × 三档
        ("M4", "int f(int n, int a[n]); int g(void){ return n; }"), // SAME × 三档
        ("M5", "int f(int n, int a[n]) { return a[0]; }"),          // SAME × 三档
        ("M6", "int f(void){ return not_a_name; } int not_a_name;"), // SAME × 三档
        ("M7", "void f(void){ int a; a = b; int b; a = b; }"),      // SAME × 三档
        ("M8", "int v; int f(void){ return v; }"),                  // SAME × 三档
        ("M9", "typedef struct S { int a; } S; S f(void){ S s; s.a = 1; return s; }"), // SAME × 三档
        ("M10", "int f(void){ struct Inner { int x; }; struct Inner i; return i.x; }"), // SAME × 三档
        ("M11", "int f(void){ enum { ONE } x; return ONE; }"), // SAME × 三档
        ("M13", "int v = __builtin_abs(1);"),                  // SAME × 三档
        ("M14", "int f(void){ int arr[] = {1,2}; return arr[2]; }"), // SAME × 三档
        ("M17", "extern int ee; int f(void){ return ee; }"),   // SAME × 三档
        ("M19", "int v = 1, w = v; int f(void){ return v + w; }"), // SAME × 三档
        ("M20", "void f(void){ int x = 1; x = x + (x); } int g(void){ return x; }"), // SAME × 三档
        ("M21", "int f(void){ return (1, zz); }"),             // SAME × 三档
        ("M23", "_Thread_local int t; int f(void){ return t; }"), // SAME × 三档
        ("M24", "int f(void){ void *p = &&lab; (void)p; lab: return 1; }"), // SAME × 三档
        ("M27", "int f(void){ return __COUNTER__; }"),         // SAME × 三档
        ("M28", "int f(void){ int i = 0; return i++ + zz; }"), // SAME × 三档
    ];
    assert!(forms.len() >= 100, "D828: 同尺本不许空转（本数 {} 枚）", forms.len());
    let legacy_severity = !host_gcc_is_15_or_newer();
    for (tag, src) in forms {
        for (mode, flags) in [
            ("gnu23", vec!["-std=gnu23"]),
            ("gnu89", vec!["-std=gnu89"]),
            ("perm", vec!["-std=gnu23", "-fpermissive"]),
        ] {
            let csrc = dir.join(format!("dcc-d828-{tag}-{mode}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d828-{tag}-{mode}-{pid}.gcc.o"));
            let mut g = host_gcc_command();
            g.args(&flags);
            if legacy_severity && mode == "gnu23" {
                g.args(["-Werror=implicit-function-declaration"]);
            }
            let g = g
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d828-{tag}-{mode}"), src, &flags);
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            assert_eq!(
                g.status.success(),
                out.status.success(),
                "d828 {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            assert_eq!(
                gobj.exists(),
                dobj.exists(),
                "d828 {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            let mut gv: Vec<(String, String, u32, u32)> = d838_gcc_diags(&gs);
            let dv: Vec<(String, String, u32, u32)> = d838_dcc_diags(&ds);
            gv.sort();
            let mut dv = dv;
            dv.sort();
            let legacy_implicit = legacy_severity && mode == "gnu23" && matches!(*tag, "X1" | "X2");
            if !legacy_implicit {
                assert_eq!(
                    gv, dv,
                    "d828 {tag} {mode}: 两侧诊断整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
            }
            fs::remove_file(&csrc).ok();
            fs::remove_file(&gobj).ok();
            fs::remove_file(&dobj).ok();
        }
    }
}

#[test]
fn d864_for_init_decl_c89_modes_match_the_host_gcc() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("F1", "void f(void){ for (int i = 0; i < 2; i++) {} }"),
        ("F2", "void f(void){ for (int i = 0; i < 2; i++) {} for (int j = 0; j < 2; j++) {} }"),
        ("F3", "void f(void){ int i; for (i = 0; i < 2; i++) {} }"),
        ("F4", "void f(void){ for (int i = 0; i < 2; i++) {} } void g(void){ for (int k = 0; k < 2; k++) {} }"),
        ("F6", "void f(void){ for (register int i = 0; i < 2; i++) {} }"),
        ("F7", "void f(void){ for (int i = 0, j = 1; i < 2; j++) {} }"),
        ("F8", "void f(void){ for (int i = 0; i < 2; i++) { int a = i; } }"),
        ("F10", "void f(void){ while (1) { for (int i = 0; i < 2; i++) {} } }"),
    ];
    for (tag, src) in forms {
        for (mode, flags) in [
            ("gnu89", vec!["-std=gnu89"]),
            ("c89", vec!["-std=c89"]),
            ("gnu23", vec!["-std=gnu23"]),
            ("gnu89-perm", vec!["-std=gnu89", "-fpermissive"]),
        ] {
            let csrc = dir.join(format!("dcc-d864-{tag}-{mode}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d864-{tag}-{mode}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .args(&flags)
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d864-{tag}-{mode}"), src, &flags);
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            assert_eq!(
                g.status.success(),
                out.status.success(),
                "d864 {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            assert_eq!(
                gobj.exists(),
                dobj.exists(),
                "d864 {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            let mut gv = d838_gcc_diags(&gs);
            let mut dv = d838_dcc_diags(&ds);
            gv.sort();
            dv.sort();
            assert_eq!(
                gv, dv,
                "d864 {tag} {mode}: 两侧诊断整串不同（含那枚伴句）\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            fs::remove_file(&csrc).ok();
            fs::remove_file(&gobj).ok();
            fs::remove_file(&dobj).ok();
        }
    }
}

#[test]
fn d861_sizeof_incomplete_types_match_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("S1", "int v = sizeof (struct Q);"),
        ("S2", "struct S; int f(void){ return sizeof(struct S); }"),
        ("S3", "int f(void){ return sizeof (struct Q); }"),
        ("S4", "union U; unsigned long f(void){ return sizeof (union U); }"),
        ("S5", "enum E; unsigned long f(void){ return sizeof (enum E); }"),
        ("S6", "typedef struct T T; int f(void){ return sizeof(T); }"),
        ("S7", "struct Q; int f(void){ return sizeof (struct Q); } struct Q { int a; };"),
        ("S8", "struct Q { int a; }; int f(void){ return sizeof (struct Q); }"),
        ("S9", "extern int arr[]; int f(void){ return sizeof arr; }"),
        ("S11", "int f(void){ return sizeof (int[]); }"),
        ("S12", "int f(void){ return sizeof (int[0]); }"),
        ("S13", "struct S { int a[]; }; int f(void){ struct S s; return sizeof s; }"),
        ("S14", "struct S { int a[]; }; int f(void){ return sizeof (struct S); }"),
        ("S15", "struct S { int a[]; }; int f(void){ return _Alignof (struct S); }"),
        ("S16", "int f(void){ struct Q *p; return sizeof *p; }"),
        ("S17", "int f(void){ return _Alignof (struct Q); }"),
        ("S18", "int arr[sizeof (struct Q)];"),
        ("S19", "int f(void){ return sizeof (void); }"),
        ("S20", "int f(void){ return sizeof (int); }"),
        ("S21", "void f(void); int g(void){ return sizeof f; }"),
        ("S22", "int f(void){ return sizeof (void (*)(void)); }"),
        ("S23", "int f(void){ return sizeof (void *); }"),
        ("S25", "struct Q; typedef struct Q Q; int f(void){ return sizeof (Q); }"),
        ("S27", "extern struct Q q; int f(void){ return sizeof q; }"),
        ("S28", "struct Q { }; int f(void){ return sizeof (struct Q); }"),
        ("S29", "int f(void){ return sizeof (struct Q) + sizeof (struct R); }"),
        ("S30", "int f(void){ return sizeof (char); }"),
        ("S32", "int v = sizeof (struct Q) ; struct Q { int a; };"),
        ("S33", "int f(void){ return sizeof (union { struct Q s; }); }"),
        ("S34", "int f(void){ int *p; return sizeof p; }"),
        ("S35", "int f(void){ return sizeof (struct Q) ? 1 : 2; }"),
        ("T2", "int f(void){ return __alignof__ (struct Q); }"),
        ("T3", "int f(void){ return _Alignof (struct Q); }"),
        ("T8", "enum { N = sizeof (struct Q) };"),
        ("T10", "int f(void){ struct S { int a[]; }; return sizeof (struct S); }"),
        ("T11", "int f(void){ return sizeof (struct Q *); }"),
        ("T12", "int f(void){ return sizeof (struct Q **); }"),
        ("T13", "struct Q; int f(void){ struct Q *p; return sizeof (*p); }"),
        ("T15", "int f(void){ return sizeof (union { struct Q s; }); }"),
        ("T16", "int f(void){ int a[2]; return sizeof a[0]; }"),
        ("T18", "void f(void); int g(void){ return sizeof f; }"),
        ("T19", "int f(void){ return sizeof (void (*)(void)); }"),
        ("T20", "int f(void){ return sizeof (void); }"),
        ("U1", "int f(void){ static int x[0]; return sizeof x; }"),
        ("U2", "extern int arr[]; int f(void){ return sizeof arr; }"),
        ("U3", "extern int arr[]; int f(void){ return sizeof *arr; }"),
        ("U5", "int f(void){ int a[0]; return 0; }"),
        ("U6", "int v = sizeof (int[0]);"),
        ("U7", "int v = sizeof (int[]);"),
        ("U9", "extern int arr[]; int f(void){ return _Alignof (arr); }"),
        ("U10", "int f(void){ extern int e[]; return sizeof e; }"),
        ("U12", "int f(void){ int a[2]; return sizeof a; }"),
        ("U14", "int f(void){ return sizeof (struct Q); } struct Q { int a; };"),
        ("U15", "int f(void){ return sizeof (enum E); } enum E { A };"),
        ("U16", "enum E; int f(void){ return sizeof (enum E); } enum E { A };"),
        ("V1", "extern unsigned long arr[]; unsigned f(void){ return sizeof arr; }"),
        ("V3", "extern short ss[]; int f(void){ return sizeof ss; }"),
        ("V4", "extern unsigned char uc[]; int f(void){ return sizeof uc; }"),
        ("V5", "extern long double ld[]; int f(void){ return sizeof ld; }"),
        ("V6", "extern struct Q q; int f(void){ return _Alignof (q); }"),
        ("V8", "extern int arr[]; int f(void){ return _Alignof (arr); }"),
        ("V9", "int f(void){ return _Alignof (int[]); }"),
        ("V10", "extern long arr[]; int f(void){ return sizeof arr; }"),
        ("V11", "extern unsigned arr[]; int f(void){ return sizeof arr; }"),
        ("V12", "extern int arr[][3]; int f(void){ return sizeof arr; }"),
        ("V14", "int f(void){ return sizeof (int[]); }"),
    ];
    let legacy_flexible_member = !host_gcc_is_15_or_newer();
    for (tag, src) in forms {
        for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
            let csrc = dir.join(format!("dcc-d861-{tag}-{mode}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d861-{tag}-{mode}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .args(&flags)
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d861-{tag}-{mode}"), src, &flags);
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            let legacy_gap =
                legacy_flexible_member && matches!(*tag, "S13" | "S14" | "S15" | "T10");
            if legacy_gap {
                assert!(
                    out.status.success() && dobj.exists(),
                    "d861 {tag} {mode}: GCC 15 接受的柔性数组成员被 dcc 拒收\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert!(
                    d838_dcc_diags(&ds).is_empty(),
                    "d861 {tag} {mode}: 合法柔性数组成员不应交诊断\n{ds}",
                );
            } else {
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d861 {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d861 {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                let mut gv = d838_gcc_diags(&gs);
                let mut dv = d838_dcc_diags(&ds);
                gv.sort();
                dv.sort();
                assert_eq!(
                    gv, dv,
                    "d861 {tag} {mode}: 两侧诊断整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
            }
            fs::remove_file(&csrc).ok();
            fs::remove_file(&gobj).ok();
            fs::remove_file(&dobj).ok();
        }
    }
}

#[test]
fn d862_typedef_name_in_value_position_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("A1", "typedef int T; int f(void){ return T; }"),
        ("A2", "typedef int T; int f(void){ T x; return 0; }"),
        ("A3", "typedef int T; int f(void){ return T + 1; }"),
        ("A4", "typedef int T; int f(void){ return (T)1; }"),
        ("A5", "typedef int T; int f(void){ return sizeof T; }"),
        ("A6", "typedef int T; int f(void){ return T(); }"),
        ("A7", "typedef int T; int f(void){ int *p; return *p = T, 0; }"),
        ("A8", "typedef struct S S; int f(void){ return S; }"),
        ("A9", "typedef int T; int v = T;"),
        ("A11", "typedef int T; int f(void){ return T[0]; }"),
        ("A12", "typedef int T; int f(void){ return -T; }"),
        ("A13", "typedef int T; int f(void){ return T ? 1 : 2; }"),
        ("A15", "typedef int T; int f(void){ { int T = 1; return T; } }"),
        ("A16", "typedef int T; int f(void){ int T = 1; return T; }"),
        ("A17", "typedef int T; int f(int T){ return T; }"),
        ("A20", "typedef int T; int f(void){ return (int)T; }"),
        ("A21", "enum E { A }; int f(void){ return E; }"),
        ("A22", "struct S { int a; }; int f(void){ return S; }"),
        ("A23", "typedef int T; int f(void){ return T = 1; }"),
        ("A24", "typedef int T; int f(void){ return &T; }"),
        ("A25", "typedef int T; int f(void){ return 1 + T; }"),
        ("A26", "typedef int T; int f(void){ for (T i = 0; i < 1; i++); return 0; }"),
        ("A27", "typedef int T; int f(void){ return _Generic(T, int: 1); }"),
        ("A28", "typedef int arr5[5]; int f(void){ arr5 a; return a[0]; }"),
        ("G1", "typedef int T; int f(void){ return _Generic(T, int: 1, default: 2); }"),
        (
            "G2",
            "typedef int T; int f(void){ int x = 1; return _Generic(x, T: 1, default: 2); }",
        ),
        (
            "G4",
            "typedef int T; int f(void){ return _Generic((T){0}, int: 1, default: 2); }",
        ),
        ("G5", "typedef int T; int f(void){ return _Generic(1, T: 1, default: 2); }"),
    ];
    let legacy_generic_type = !host_gcc_is_15_or_newer();
    for (tag, src) in forms {
        for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
            let csrc = dir.join(format!("dcc-d862-{tag}-{mode}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d862-{tag}-{mode}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .args(&flags)
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d862-{tag}-{mode}"), src, &flags);
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            let legacy_gap = legacy_generic_type && matches!(*tag, "A27" | "G1");
            if legacy_gap {
                assert!(
                    out.status.success() && dobj.exists(),
                    "d862 {tag} {mode}: GCC 15 接受的 `_Generic` 类型控制位被 dcc 拒收\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert!(
                    d838_dcc_diags(&ds).is_empty(),
                    "d862 {tag} {mode}: 合法 `_Generic` 类型控制位不应交诊断\n{ds}"
                );
            } else {
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d862 {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d862 {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                let mut gv = d838_gcc_diags(&gs);
                let mut dv = d838_dcc_diags(&ds);
                gv.sort();
                dv.sort();
                assert_eq!(
                    gv, dv,
                    "d862 {tag} {mode}: 两侧诊断整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
            }
            fs::remove_file(&csrc).ok();
            fs::remove_file(&gobj).ok();
            fs::remove_file(&dobj).ok();
        }
    }
}

#[expect(dead_code)]
fn d865_missing_member_of_a_complete_record_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("A1", "struct S { int a; }; int f(struct S s){ return s.b; }"),
        ("A2", "struct S { int a; }; struct S s; int f(void){ return s.b; }"),
        ("A3", "struct S { int a; }; int f(struct S *p){ return p->b; }"),
        ("A4", "union U { int a; }; int f(union U u){ return u.b; }"),
        ("A7", "struct S { int a; }; int f(struct S s){ return s.b + s.c; }"),
        ("A9", "struct S { int a; }; struct T { int b; }; int f(struct S s, struct T t){ return s.x + t.y; }"),
        ("A10", "struct S { int a; }; int f(void){ struct S s; return s.b; }"),
        ("A16", "struct S { int a; }; struct S g[2]; int f(void){ return g[0].b; }"),
        ("A17", "struct S { int a; }; int f(void){ struct S s; return (&s)->b; }"),
        ("A19", "struct { int a; } x; int f(void){ return x.b; }"),
        ("A22", "struct S { int a; }; int f(struct S s){ s.b = 1; return s.a; }"),
        ("A25", "struct S { int a; }; int f(struct S s){ return ((struct S){1}).b; }"),
        ("A26", "struct S { int a; }; struct S *f(struct S s){ return &s.b; }"),
        ("A29", "struct S { int a; }; struct T { int a; }; int f(struct S s, struct T t){ return s.x; }"),
        ("A30", "struct S { int a; }; int f(struct S *p){ return p->b; } int g(struct S *q){ return q->c; }"),
        ("B1", "struct S { int alpha; }; int f(struct S s){ return s.a; }"),
        ("B5", "struct S { int alpha; int beta; }; int f(struct S s){ return s.gam; }"),
        ("B7", "struct S { int abcdefgh; }; int f(struct S s){ return s.a; }"),
        ("B9", "struct S { int a; }; typedef struct S S; int f(void){ struct S x; return x.b; }"),
        ("B16", "struct S { int a; }; struct S *p; int f(void){ return p->b; }"),
        ("B19", "struct S { int a; }; int f(void){ struct S x[2]; return x[1].b; }"),
        ("B20", "struct S { int a; }; int f(void){ struct S *x; return x[1].b; }"),
        ("B21", "struct Outer { struct { int c; } in; }; int f(void){ struct Outer o; return o.in.b; }"),
        ("B22", "struct S { int a; }; struct T { int a; }; int f(void){ struct T t; return t.b; }"),
        ("B23", "struct S { int a; }; int f(void){ struct S s = {1}; return s.a + s.b; }"),
        ("B24", "struct S { int a; }; int f(struct S s){ return s.b; } struct S g; int h(void){ return g.b; }"),
        ("B25", "struct S { int a; }; int f(void){ return ((struct S){1}).b; }"),
        ("B26", "struct S { int a; }; int f(struct S s){ int b = s.b; return b; }"),
        ("B27", "struct S { int a; }; void f(void){ struct S s; s.b; }"),
        ("B28", "struct S { int a; }; struct S s; void f(void){ s.b = 1; }"),
        ("B30", "struct S { int a; }; _Static_assert(1,\"x\"); int f(struct S s){ return s.b; }"),
        ("X1", "struct S; struct S { int a; }; int f(void){ struct S *p; return p->b; }"),
        ("X3", "struct S { int a; }; struct S; int f(void){ struct S *p; return p->b; }"),
        ("X7", "struct S { int a; }; int f(void){ struct S p[2]; return p[1].b; }"),
        ("X8", "struct S { int a; }; int f(struct S p){ return p.b; } int g(struct S q){ return q.b; }"),
    ];
    let neighbors: &[(&str, &str)] = &[
        ("A12", "struct S { int a; }; int f(int n){ return n.b; }"),
        ("A13", "struct S { int a; }; int f(struct S s){ return s.a.b; }"),
        ("A15", "struct S { int a; }; int f(struct S *p){ return p->a->b; }"),
        ("A18", "struct S { int a; }; int s; int f(void){ return s.b; }"),
        ("A24", "enum E { E1 }; int f(enum E e){ return e.b; }"),
        ("A27", "struct S { int a; }; int f(struct S s){ return s.a; }"),
    ];
    let legit: &[(&str, &str)] = &[
        ("C1", "struct S { int a; }; int f(struct S s){ return s.a; }"),
        ("C2", "typedef struct S { int a; } S_t; int f(S_t s){ return s.a; }"),
        (
            "C3",
            "struct Outer { struct { int c; } in; }; int f(struct Outer o){ return o.c; }",
        ),
        ("C4", "struct S { int b : 1; }; int f(struct S s){ return s.b; }"),
        ("C5", "struct S { int a; }; struct S g[2]; int f(void){ return g[0].a; }"),
        ("C6", "union U { int a; float f; }; int f(union U u){ return u.a; }"),
        ("C7", "struct S { int a; } *p; int f(void){ return p->a; }"),
        (
            "C8",
            "struct S { struct S *next; int a; }; int f(struct S *s){ return s->next->a; }",
        ),
        ("C9", "struct S; extern struct S es; int f(struct S *p){ return 0; }"),
        ("C10", "typedef struct { int a; } A; int f(A x){ return x.a; }"),
        (
            "C11",
            "struct S { int a; }; struct T { struct S s; }; int f(struct T t){ return t.s.a; }",
        ),
        ("C12", "struct S { int a[2]; }; int f(struct S s){ return s.a[1]; }"),
        ("C13", "struct S { char n[4]; }; int f(struct S *p){ return p->n[0]; }"),
        ("C15", "struct S { int a; }; int f(void){ struct S arr[3]; return arr->a; }"),
        ("C16", "struct S { int : 3; int a; }; int f(struct S s){ return s.a; }"),
        (
            "C17",
            "struct S { union { int i; float f; }; }; int f(struct S s){ return s.i; }",
        ),
        ("C18", "struct S { int a; }; int f(void){ struct S s = {1}; return s.a; }"),
        ("C19", "struct S { int a; }; typedef struct S S; int f(S s){ return s.a; }"),
        ("C20", "struct S { volatile const int a; }; int f(struct S s){ return s.a; }"),
        ("C21", "struct S { int a; }; int f(struct S *p){ return p[1].a; }"),
        ("C22", "struct S { int a; }; int f(void){ struct S *p; return p->a; }"),
        (
            "C23",
            "struct node { struct node *next; }; int f(struct node *n){ return n->next == 0; }",
        ),
        (
            "C24",
            "struct S { struct { int x; } ; int a; }; int f(struct S s){ return s.x + s.a; }",
        ),
        ("C25", "struct S { int a; }; int f(struct S s, struct S t){ return s.a + t.a; }"),
        ("C26", "typedef struct S S_t; struct S { int a; }; int f(S_t s){ return s.a; }"),
        (
            "C28",
            "struct S { long a; }; int f(struct S *p, struct S *q){ return p->a < q->a; }",
        ),
        ("C29", "struct S { int a; } arr[2]; int f(void){ return arr[1].a; }"),
        (
            "C30",
            "struct S { struct S *a; }; struct S s; int f(void){ return s.a->a == &s; }",
        ),
        ("X2", "struct S; struct S { int a; }; int f(void){ struct S *p; return p->a; }"),
    ];
    for (label, cases) in [("form", forms), ("neighbor", neighbors), ("legit", legit)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d865-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d865-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d865-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d865 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d865 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                let mut gv = d838_gcc_diags(&gs);
                let mut dv = d838_dcc_diags(&ds);
                gv.sort();
                dv.sort();
                assert_eq!(
                    gv, dv,
                    "d865 {label} {tag} {mode}: 两侧诊断整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d880_incomplete_parameters_match_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let ask: &[(&str, &str)] = &[
        ("G1", "struct S; int f(struct S s){ return 0; }"),
        ("G3", "struct S; int f(struct S s){ return 0; } void g(void){ }"),
        ("G4", "struct S; enum E; int f(struct S s, enum E e){ return 0; }"),
        ("G5", "struct S; int f(struct S){ return 0; }"),
        ("G6", "struct S; int f(int n, struct S s){ return 0; }"),
        ("G8", "struct S; int f(struct S s[2]){ return 0; }"),
        ("G12", "union U; int f(union U u){ return 0; }"),
        ("G13", "enum E; int f(enum E e){ return 0; }"),
        ("G14", "typedef struct S S_t; int f(S_t s){ return 0; }"),
        ("G15", "struct S; int f(struct S s) { struct T t; return 0; }"),
        ("G18", "struct S; int f(const struct S s){ return 0; }"),
        (
            "G20",
            "struct S; int f(struct S s){ return 0; } int f2(struct S t){ return 0; }",
        ),
        ("G23", "struct S; typedef struct S S; int f(S s, S t){ return 0; }"),
        ("G28", "struct S; _Static_assert(1,\"x\"); int f(struct S s){ return 0; }"),
        ("G29", "struct S; int f(struct S s, int){ return 0; }"),
        ("G30", "struct S; int f(struct S (*p)[2]){ return 0; }"),
        ("G31", "struct S; int f(struct S s){ struct S y; return 0; }"),
        ("H1", "struct S; int f(struct S a[]){ return 0; }"),
        ("H2", "struct S; int f(struct S a[]);"),
        ("H5", "struct S; int f(struct S a[2][3]){ return 0; }"),
        ("H7", "struct S; int f(struct S s){ return 0; } struct S { int a; };"),
        ("H9", "struct S; typedef struct S S_t; int f(S_t s){ return 0; }"),
        ("H10", "struct S; int f(struct S s, struct S t){ return 0; }"),
        ("H11", "struct S; void f(struct S) {}"),
        ("H13", "union U; int f(union U a[2]){return 0;}"),
        ("H15", "struct S; int f(int n, struct S a[n]){return 0;}"),
        ("H17", "struct S; int f(struct S s) { struct S *p = &s; return 0; }"),
        ("H18", "enum E; int f(enum E e){ return 0; }"),
        ("H19", "struct S; int f(struct S s, int t, struct S u){ return 0; }"),
        ("H20", "struct S; int f(struct S a[3]){}"),
        ("H21", "struct S; int f(struct S (*p)[2]);"),
        ("H23", "struct S; int f(struct S s){ return (int)&s; }"),
        ("H24", "struct S; int f(struct S s, ...){ return 0; }"),
        (
            "H29",
            "struct S; int f(struct S a[2]){ return 0; } int g(struct S b[]){ return 0; }",
        ),
        ("H30", "struct S; int f(struct S (*p)[2]){}"),
        ("H31", "struct S; int f(void (*g)(struct S a[2])){ return 0; }"),
        (
            "H32",
            "struct S; typedef void (*T)(struct S a[]); T v; int h(void){ return 0; }",
        ),
        ("H33", "struct S; int f(struct S a[2], struct S b[3]){ return 0; }"),
        ("H34", "struct S; void f(struct S a[]);"),
        ("H37", "struct S; int f(struct S a[2][3]){ return 0; }"),
        ("H38", "struct S; int f(struct S (*p)[2][3]){ return 0; }"),
        ("H39", "struct S; int f(struct S a[2][3][4]){ return 0; }"),
        ("H40", "struct S; int f(void (*g)(struct S a[2][3])){ return 0; }"),
        ("H41", "union U; int f(union U a[2][3]){ return 0; }"),
        ("H46", "struct S; int f(struct S a[]){ struct S b[2]; return 0; }"),
        ("H47", "struct S; void f(struct S a[2], int);"),
    ];
    let legit: &[(&str, &str)] = &[
        ("G2", "struct S; void f(struct S s);"),
        ("G7", "struct S; int f(void (*g)(struct S s)){ return 0; }"),
        ("G11", "struct S { int a; }; int f(struct S s){ return 0; }"),
        ("G16", "struct S; int f(struct S s); int g(void){ return 0; }"),
        ("G17", "struct S; int f(struct S *s){ return 0; }"),
        ("G32", "struct Q; struct Q { int a; }; int f(struct Q q){ return 0; }"),
        ("H3", "int f(int a[]){ return 0; }"),
        ("H4", "int f(int a[2][3]){ return 0; }"),
        ("H35", "struct S; int f(struct S (*g)(void)){ return 0; }"),
        ("H45", "typedef struct S S_t; struct S { int x; }; int f(S_t a[2]){ return 0; }"),
    ];
    assert_eq!(ask.len() + legit.len(), 56, "D880: 两档同读的实测五十六形，一枚不许掉");
    for (label, cases) in [("ask", ask), ("legit", legit)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d880-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d880-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d880-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d880 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d880 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                let mut gv = d838_gcc_diags(&gs);
                let mut dv = d838_dcc_diags(&ds);
                gv.sort();
                dv.sort();
                assert_eq!(
                    gv, dv,
                    "d880 {label} {tag} {mode}: 两侧诊断整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d879_missing_member_at_a_designator_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let ask: &[(&str, &str)] = &[
        ("E1", "struct S { int a; }; struct S s = { .b = 1 };"),
        ("E3", "struct S { int a; }; struct S arr[1] = { { .b = 1 } };"),
        (
            "E4",
            "struct S { int a; }; struct T { struct S s; }; struct T t = { .s.b = 1 };",
        ),
        ("E7", "struct S { int a; }; int f(void){ struct S s = { .b = 1 }; return s.a; }"),
        ("E9", "union U { int a; }; union U u = { .b = 1 };"),
        ("E15", "struct S { int a; }; struct S f(void){ return (struct S){ .b = 1 }; }"),
        (
            "E20",
            "struct S { int a; }; struct T { struct S in; }; struct T t = { .in.b = 1 };",
        ),
        (
            "E14",
            "struct S { int a; }; struct S gs = { .b = 1 }; int f(void){ return gs.a; }",
        ),
        (
            "E15b",
            "struct S { int a; }; struct S f(void){ return (struct S){ .b = 1, .a = 2 }; }",
        ),
        (
            "E26",
            "struct S { int a; }; struct S arr[2] = { [0] = { .b = 1 }, [1] = { .a = 2 } };",
        ),
        ("E27", "struct S { int a; }; union U { struct S s; }; union U u = { .s.b = 1 };"),
        ("E28", "struct S { int a; }; struct S s = { .B = 1 };"),
        ("E31", "struct S; struct S { int a; }; struct S s = { .b = 1 };"),
        (
            "E33",
            "struct S; struct S { int a; }; int f(void){ struct S s = { .b = 1 }; return 0; }",
        ),
    ];
    let clean: &[(&str, &str)] = &[
        ("E24", "struct S { struct { int a; }; }; struct S s = { .a = 1 };"),
        ("E25", "struct S { int a; }; struct S s = { .a = 1 };"),
        ("E32", "struct S { struct { struct { int a; }; }; }; struct S s = { .a = 1 };"),
        ("E10", "struct S { int a; }; struct S s = { .a = 1, .a = 2 };"),
    ];
    assert_eq!(ask.len() + clean.len(), 18, "D879: 两档同读的实测十八形，一枚不许掉");
    for (label, cases) in [("ask", ask), ("clean", clean)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d879-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d879-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d879-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d879 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d879 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                let mut gv = d838_gcc_diags(&gs);
                let mut dv = d838_dcc_diags(&ds);
                gv.sort();
                dv.sort();
                assert_eq!(
                    gv, dv,
                    "d879 {label} {tag} {mode}: 两侧诊断整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[test]
fn d883_d884_designator_mismatch_sentences_match_the_host_gcc_two_modes() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`.work_tmp/st_d883/post2_gnu23.log`
    // 与 `post2_gnu89.log`：五十二形两档逐枚比过）。本座只比**那三句**（`E1162`/`E1163`/`E1160`）的
    // 整串读数与红线 `rc`/产物；伴句 `note: (near initialization for …)`（⚪ `D856`）、
    // `warning: excess elements in struct initializer`（⚪ `D776`）、
    // `braces around scalar initializer` / `extra brace group at end of initializer`（⚪ `D889`）
    // 与 `-Wint-conversion` 那一家都不在本座尺内 ⇒ 各自住在自己的格子里。
    // 不进的两侧按实测留着：`F20`（复合字面量在静态初值位 = 别格的两句 + 红线）与
    // `F35`（成员本身是不完整类型时 gcc 在同一列交**两枚**名子句，本座交一枚 = 别格的债）。
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let ask: &[(&str, &str)] = &[
        ("F1", "struct S { int a; }; struct S s = { [0] = 1 };"),
        ("F2", "struct S { int a; }; struct S s = { [0] = 1, .b = 2 };"),
        ("F3", "int v = 1; int arr[1] = { [0] = { [0] = 1 } };"),
        ("F4", "struct S { int a; }; struct S arr[1] = { [0] = { [0] = 1 } };"),
        ("F5", "union U { int a; }; union U u = { [0] = 1 };"),
        ("F8", "struct S { int a; }; struct S s = { [0].a = 1 };"),
        ("F9", "struct S { int a; }; struct S s = { .a.b = 1 };"),
        ("F10", "struct S { int a; }; struct S s = { .a = { .b = 1 } };"),
        ("F11", "struct S { int a; }; struct T { struct S s; }; struct T t = { .s.a.b = 1 };"),
        ("F13", "struct S { int a; }; struct S s = { .a = 1, [0] = 2 };"),
        ("F14", "int v = { [0] = 1 };"),
        ("F15", "struct S { int a; }; struct S gs = { [0] = 1 }; int f(void){ return gs.a; }"),
        ("F16", "struct S { int a; }; struct S s = { [2] = 1 };"),
        ("F17", "struct S { int a; }; union U { struct S s; }; union U u = { .s = { [0] = 1 } };"),
        ("F19", "int arr[2][2] = { [0].x = 1 };"),
        ("F21", "struct S { int a; }; struct S *p = { [0] = 1 };"),
        ("F22", "struct S { int a; }; struct S s = { [0] = 1, [1] = 2 };"),
        ("F23", "struct S { int a; }; struct S s = { .a = 1, .b = 2 };"),
        ("F24", "struct S { int a; }; struct S s = { [0 ... 1] = 1 };"),
        ("F25", "struct S { int a; }; struct S s = { .a[0] = 1 };"),
        ("F26", "struct S { int a; int b[2]; }; struct S s = { .b.c = 1 };"),
        ("F27", "int arr[2] = { [0].x = 1 };"),
        ("F28", "int arr[2][2] = { [0 ... 1].x = 1 };"),
        ("F29", "struct S { int a; }; struct S s = { [0] = { [0] = 1 } };"),
        ("F30", "struct S { int a; }; struct S s = { .a = { [0] = 1 } };"),
        ("F31", "struct S { int a; }; struct T { struct S x; }; struct T t = { .x.a.b = 1, [0] = 2 };"),
        ("F32", "struct S { int a; }; struct S s = { .a.b = { [0] = 1 } };"),
        ("F33", "struct S { int a; }; struct S s = { [0].a = { [1] = 2 } };"),
        ("F34", "struct S { int a; }; struct S s = { [0] = { .a = 1 } };"),
        ("F36", "struct T { int b; }; struct S { int a; struct T t; }; struct S s = { .t.b.c = 2 };"),
        ("F37", "struct T { int b; }; struct S { int a; struct T t; }; struct S s = { .t.z = { [0] = 1 } };"),
        ("F38", "struct T { int b; }; struct S { int a; struct T t; }; struct S s = { .t.z = { .q = 1 } };"),
        ("F39", "struct Q; struct Q q = { .b = { [0] = 1 } };"),
        ("F40", "struct Q; struct Q q = { [0] = 1 };"),
        ("F41", "struct V { int y; }; struct T { struct V v; }; struct S { struct T t; }; struct S s = { .t.z = { .y = 1 } };"),
        ("F42", "struct V { int y; }; struct T { int n; }; struct S { struct T t; }; struct S s = { .t.z = { .y = 1 } };"),
        ("F43", "struct Q; struct Q q = { [0] = { .b = 1 } };"),
        ("F44", "struct S { int a; }; struct S *p = { [0] = { .a = 1 } };"),
        ("F51", "struct S { int a; struct S *n; }; struct S s = { .n = 0, [1] = 2 };"),
        ("F52", "struct S { int a; }; struct S s = { [0].a = { .b = 1 } };"),
    ];
    let clean: &[(&str, &str)] = &[
        ("F6", "int arr[2] = { [0] = 1, [1] = 2 };"),
        ("F7", "int arr[2] = { [0 ... 1] = 1 };"),
        ("F12", "int arr[2]; int *p = arr; struct S { int a; };"),
        ("F18", "int arr[2][2] = { [0][1] = 1 };"),
        ("F45", "struct S { int a[2]; }; struct S s = { .a = { [0] = 1 } };"),
        ("F46", "struct S { int a[2]; }; struct S s = { .a[0] = 1 };"),
        (
            "F47",
            "struct S { int a; }; struct S arr[2] = { [0] = { .a = 1 }, [1] = { .a = 2 } };",
        ),
        ("F48", "union U { int a; }; union U u = { .a = 1 };"),
        ("F49", "struct S { int a; }; struct S arr[1] = { { .a = 1 } };"),
        ("F50", "struct S { int a; }; struct S s = { .a = 1, .a = 2 };"),
    ];
    assert_eq!(ask.len() + clean.len(), 50, "D883/D884: 两档同读的实测五十形，一枚不许掉");
    for (label, cases) in [("ask", ask), ("clean", clean)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d883-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d883-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d883-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d883 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d883 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                let keep = |v: &[(String, String, u32, u32)]| -> Vec<(String, String, u32, u32)> {
                    v.iter()
                        .filter(|(_, m, _, _)| {
                            m.contains("array index in non-array")
                                || m.contains("field name not in record")
                                || m.contains("has no member named")
                        })
                        .cloned()
                        .collect()
                };
                let mut gv = keep(&d838_gcc_diags(&gs));
                let mut dv = keep(&d838_dcc_diags(&ds));
                gv.sort();
                dv.sort();
                assert_eq!(
                    gv, dv,
                    "d883 {label} {tag} {mode}: 本座那三句不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[test]
fn d866_block_scope_array_without_a_bound_matches_the_host_gcc_two_modes() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`.work_tmp/st_d866/forms_all.tsv` 四十形
    // 两档逐枚比过：修前三十枚里有 **21 枚红线**（假收非法程序 + 落产物），修后**零枚**）。
    // 本座只比 `array size missing in ‘a’` 与 `static` 那一面的 `storage size of ‘a’ isn’t known`
    // 两句（按文本过滤），因为同一形里 gcc 还会交 ⚪ 的伴句与 🟢 `D861` 的 `sizeof` 那一句
    //（`A1` 多一句那一半归 ⚪ `D857`；`B17` 的两句先后归 ⚪ 见 🟢 `D778` 的追加）。
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let ask: &[(&str, &str)] = &[
        ("A1", "int f(void){ int a[]; return sizeof a; }"),
        ("A8", "int f(void){ int a[]; }"),
        ("A12", "int f(void){ static int a[]; }"),
        ("A13", "int f(void){ int a[]; int b[2]; a[0]=1; return b[0]; }"),
        ("A15", "int f(int n){ int a[]; return n; }"),
        ("A17", "int f(void){ int a[]; typedef int T[]; return 0; }"),
        ("A18", "void f(void){ int a[]; }"),
        ("A20", "int f(void){ register int a[]; return 0; }"),
        ("B1", "int f(void){ int a[]; int b[] = { 1 }; return 0; }"),
        ("B2", "int f(void){ int a[], b; return 0; }"),
        ("B3", "int f(void){ int a[2], b[]; return 0; }"),
        ("B4", "int f(void){ { int a[]; } return 0; }"),
        ("B8", "int f(void){ int a[]; int b[]; return 0; }"),
        ("B9", "int f(void){ char s[]; return 0; }"),
        ("B10", "int f(void){ int a[3]; typeof(int[]) x; return 0; }"),
        ("B11", "int f(void){ extern int a[]; int b[]; return 0; }"),
        ("B12", "struct S { int x; }; int f(void){ struct S s[]; return 0; }"),
        ("B13", "int f(void){ int a[] __attribute__((unused)); return 0; }"),
        ("B14", "int main(void){ int arr[]; arr[0]=1; return 0; }"),
        ("B15", "int f(void){ int a[][2]; return 0; }"),
        ("B16", "int f(void){ static int a[][2]; return 0; }"),
        ("B17", "int f(void){ _Thread_local int a[]; return 0; }"),
        ("B18", "int f(void){ int a[] = { 1 }, b[]; return 0; }"),
        ("B20", "int f(void){ const int a[]; return 0; }"),
    ];
    let clean: &[(&str, &str)] = &[
        ("A2", "int a[];"),
        ("A3", "int a[] = { 1, 2 };"),
        ("A4", "int f(void){ int a[] = { 1, 2 }; return a[1]; }"),
        ("A5", "extern int a[];"),
        ("A6", "int f(void){ extern int a[]; return 0; }"),
        ("A7", "void f(int a[]);"),
        ("A9", "typedef int T[];"),
        ("A10", "int a[]; int a[3];"),
        ("A11", "struct S { int a[]; };"),
        ("A14", "int g(void); int a[] = { 1 }; int f(void){ return a[0] + g(); }"),
        ("A16", "extern int a[] = { 1, 2 };"),
        ("A19", "int arr[]; int f(void){ return arr[0]; }"),
        ("B5", "int f(void){ int (*p)[]; return 0; }"),
        ("B6", "int f(void){ int a[] = {}; return 0; }"),
        ("B7", "void f(int a[]) { }"),
        ("B19", "int a[]; int f(void){ return a[0]; }"),
    ];
    assert_eq!(ask.len() + clean.len(), 40, "D866: 两档同读的实测四十形，一枚不许掉");
    let legacy_flexible_member = !host_gcc_is_15_or_newer();
    for (label, cases) in [("ask", ask), ("clean", clean)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d866-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d866-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d866-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                let legacy_gap = legacy_flexible_member && label == "clean" && *tag == "A11";
                if legacy_gap {
                    assert!(
                        out.status.success() && dobj.exists(),
                        "d866 {tag} {mode}: GCC 15 接受的柔性数组成员被 dcc 拒收\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                    assert!(
                        d838_dcc_diags(&ds).is_empty(),
                        "d866 {tag} {mode}: 合法柔性数组成员不应交诊断\n{ds}"
                    );
                } else {
                    assert_eq!(
                        g.status.success(),
                        out.status.success(),
                        "d866 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                    assert_eq!(
                        gobj.exists(),
                        dobj.exists(),
                        "d866 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                    let keep =
                        |v: &[(String, String, u32, u32)]| -> Vec<(String, String, u32, u32)> {
                            v.iter()
                                .filter(|(_, m, _, _)| {
                                    m.contains("array size missing")
                                        || m.contains("storage size of")
                                })
                                .cloned()
                                .collect()
                        };
                    let mut gv = keep(&d838_gcc_diags(&gs));
                    let mut dv = keep(&d838_dcc_diags(&ds));
                    gv.sort();
                    dv.sort();
                    assert_eq!(
                        gv, dv,
                        "d866 {label} {tag} {mode}: 本座那两句不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[test]
fn d870_bare_alignof_operand_matches_the_host_gcc_two_modes() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`.work_tmp/st_d870/forms_all.tsv` 二十九形
    // 两档逐枚比过：修前 **19 形红线**（不带括号的一元表达式被硬拒 = 过拒真程序），修后本电池只剩
    // 三形 `V10`/`W4`/`W10`（`(` 之后先是类型形状、其实是表达式那一族）⇒ 那三形不进本比对，另登 🔴。
    // 两档都按 `rc` + 产物在不在比；其中一部分形两侧**整串错误诊断也一字不差**，
    // 剩下的（`V3`/`V4`/`V14`/`V16` 的 `expected expression before ‘X’` 与 `V5` 在非 C23 档的
    // `‘alignof’ undeclared`）只对齐 `rc`/产物 ⇒ 那两句是 ⚪ 的户头，本座不抢答。
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("V1", "extern struct Q q; int f(void){ return __alignof__ q; }"),
        ("V2", "int f(void){ int x; return __alignof__ x; }"),
        ("V6", "int f(void){ int x; return __alignof__(x); }"),
        ("V7", "int f(void){ int a[4]; return __alignof__ a[1]; }"),
        ("V8", "struct S { int a; }; int f(void){ struct S s; return __alignof__ s.a; }"),
        ("V9", "int f(void){ int *p; return __alignof__ *p; }"),
        ("V11", "int f(void){ int x; return __alignof__ -x; }"),
        ("V12", "int f(void){ int x; return __alignof__ x + 1; }"),
        ("V13", "int f(void){ return _Alignof(int); }"),
        ("V15", "extern int arr[]; int f(void){ return __alignof__ arr[0]; }"),
        ("V17", "int f(void){ return __alignof__ 5; }"),
        ("V18", "int f(void){ double d; return __alignof__ d; }"),
        ("W1", "int f(void){ int x; return _Alignof x; }"),
        ("W11", "int f(void){ return __alignof__ +2; }"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("V3", "int f(void){ return __alignof__ int; }"),
        ("V4", "int f(void){ return _Alignof int; }"),
        ("V5", "int f(void){ int x; return alignof x; }"),
        ("V14", "int f(void){ return __alignof__ struct S { int a; }; }"),
        ("V16", "int f(void){ return __alignof__; }"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 19, "D870: 两档同读的实测 19 形，一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d870-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d870-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d870-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d870 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d870 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "note" && k != "warning");
                    dv.retain(|(k, _, _, _)| k != "note" && k != "warning");
                    gv.sort();
                    dv.sort();
                    assert_eq!(
                        gv, dv,
                        "d870 {label} {tag} {mode}: 两侧错误整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[test]
fn d877_generic_control_slot_type_or_expression_matches_the_host_gcc_two_modes() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`.work_tmp/st_d877/{forms,forms2,
    // forms3,forms4}.tsv` 七十七形两档逐枚比过）。判据：`_Generic` 的**控制位**按「类型或表达式」解析，
    // 类型读完必须紧跟 `,`。修前读数：`forms` + `forms2` 两电池 **23 形红线** = 11 形**假收非法程序 + 落产物**
    // （`_Generic(T + 0, …)` 那一族，本站从前把控制位当纯表达式读、typedef 名由 🟢 `D862` 那一枚旗豁免）
    // + 12 形**过拒真程序**（`_Generic(int, …)`／`_Generic(struct S, …)`／`_Generic(const T, …)` 那一族）。
    // `exact` 组两侧 `rc`/产物/整串错误诊断都同；`parity` 组只对齐 `rc`/产物，那七形是 ⚪ `D894` 的户头：
    // `B4`/`B5`（`T int` 那一问 gcc 由说明符串答）、`B26`/`D6`（`T(3)` 的 declarator 句）、
    // `B23`（`T }` 之后 gcc 还补三句 recovery）、`C5`（tab 那一格按制表位展开）、`D1`（EOF 之后 gcc 还补一句）。
    // 另有一形 `D8`（`typedef int T; int T = 1;` 的 `‘T’ redeclared as different kind of symbol`）**不进本比对**：
    // 那是另一枚判据 ⇒ 🔴 `D895`（新登）。
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("A1", "typedef int T; int f(void){ return _Generic(T, int: 1, default: 2); }"),
        ("A2", "typedef int T; int f(void){ return _Generic(T + 0, int: 1, default: 2); }"),
        ("A3", "typedef int T; int f(void){ return _Generic(T * 2, int: 1, default: 2); }"),
        ("A4", "typedef int T; int f(void){ int x = 1; return _Generic(x + 1, int: 1, default: 2); }"),
        ("A5", "int f(void){ return _Generic(1 + 2, int: 1, default: 2); }"),
        ("A6", "typedef int T; int f(void){ return _Generic(T[2], int: 1, default: 2); }"),
        ("A7", "typedef int T; int f(void){ return _Generic((T){0}, int: 1, default: 2); }"),
        ("A8", "typedef int T; int f(void){ int T = 1; return _Generic(T + 1, int: 1, default: 2); }"),
        ("A9", "typedef int T; int f(void){ return _Generic(T = 1, int: 1, default: 2); }"),
        ("A10", "typedef int T; int f(void){ return _Generic(T, T: 1); }"),
        ("A11", "int f(void){ return _Generic(int, int: 1, default: 2); }"),
        ("A12", "struct S; int f(void){ return _Generic(struct S, int: 1, default: 2); }"),
        ("A13", "typedef int T; int f(void){ return _Generic(T(), int: 1, default: 2); }"),
        ("A14", "typedef int T; int f(void){ return _Generic(sizeof T, int: 1, default: 2); }"),
        ("A15", "typedef int T; int f(void){ return _Generic(T, int: 1, default: 2); }"),
        ("A16", "typedef int T; typedef int U; int f(void){ return _Generic(T U, int: 1, default: 2); }"),
        ("A17", "typedef int T; int f(void){ return _Generic(T ? 1 : 2, int: 1, default: 2); }"),
        ("A18", "typedef int T; int f(void){ return _Generic(T == 1, int: 1, default: 2); }"),
        ("A19", "typedef struct S { int a; } S; int f(void){ return _Generic(S, S: 1, default: 2); }"),
        ("A20", "typedef struct S { int a; } S; int f(void){ return _Generic(S .a, int: 1, default: 2); }"),
        ("A21", "typedef int T; int f(void){ return _Generic(-T, int: 1, default: 2); }"),
        ("A22", "typedef int T; int f(void){ return _Generic(T); }"),
        ("A23", "typedef int T; int v = _Generic(T, int: 1, default: 2);"),
        ("A24", "int f(void){ int x; return _Generic(x, int: 1, default: 2); }"),
        ("A25", "typedef int T[3]; int f(void){ return _Generic(T, int *: 1, default: 2); }"),
        ("A26", "typedef int T; int f(void){ return _Generic(T, int: 1, default: 2) + 1; }"),
        ("A27", "typedef int T; int f(void){ int a[2]; return _Generic(a, int *: 1, default: 2); }"),
        ("A28", "typedef int T; int f(void){ return _Generic(T + 0 * 1, int: 1, default: 2); }"),
        ("B1", "typedef int T; int f(void){ return _Generic(T \"abc\", int: 1, default: 2); }"),
        ("B2", "typedef int T; int f(void){ return _Generic(T 'x', int: 1, default: 2); }"),
        ("B3", "typedef int T; int f(void){ return _Generic(T 1.5, int: 1, default: 2); }"),
        ("B6", "typedef int T; int f(void){ int x; return _Generic(T &x, int: 1, default: 2); }"),
        ("B7", "typedef int T; int f(void){ int x; return _Generic(T | x, int: 1, default: 2); }"),
        ("B8", "typedef int T; int f(void){ return _Generic(T : 1, int: 1, default: 2); }"),
        ("B9", "typedef int T; int f(void){ return _Generic(T ..., int: 1, default: 2); }"),
        ("B10", "int f(void){ return _Generic(unsigned, int: 1, default: 2); }"),
        ("B11", "int f(void){ return _Generic(unsigned char, int: 1, default: 2); }"),
        ("B12", "int f(void){ return _Generic(long, int: 1, default: 2); }"),
        ("B13", "typedef int T; int f(void){ return _Generic(const T, int: 1, default: 2); }"),
        ("B14", "typedef int T; int f(void){ return _Generic(T *, int: 1, default: 2); }"),
        ("B15", "typedef int T; int f(void){ return _Generic(T **, int: 1, default: 2); }"),
        ("B16", "typedef int T; int f(void){ return _Generic(T [2], int: 1, default: 2); }"),
        ("B17", "typedef int T; int f(void){ return _Generic(T (*)(void), int: 1, default: 2); }"),
        ("B18", "typedef int T; int f(void){ return _Generic(T a, int: 1, default: 2); }"),
        ("B19", "int f(void){ return _Generic(void, int: 1, default: 2); }"),
        ("B20", "typedef int T; int f(void){ return _Generic((T) + 0, int: 1, default: 2); }"),
        ("B21", "typedef int T; int f(void){ return _Generic(T + +, int: 1, default: 2); }"),
        ("B22", "typedef int T; int f(void){ return _Generic(T 5, int: 1, default: 2); }"),
        ("B24", "typedef int T; int f(void){ return _Generic(T ; , int: 1, default: 2); }"),
        ("B25", "typedef int T; int f(void){ return _Generic(T !, int: 1, default: 2); }"),
        ("B27", "typedef int T; int f(void){ return _Generic(T[2][3], int: 1, default: 2); }"),
        ("B28", "typedef int T; int f(void){ return _Generic(T * *, int: 1, default: 2); }"),
        ("C1", "typedef int T; int f(void){ return _Generic(T+0, int: 1, default: 2); }"),
        ("C2", "typedef int T; int f(void){ return _Generic(T  + 0, int: 1, default: 2); }"),
        ("C3", "typedef int T; int f(void){ return _Generic(T +0, int: 1, default: 2); }"),
        ("C4", "typedef int T; int f(void){ return _Generic(T ); }"),
        ("C6", "typedef int T; int f(void){ return _Generic(T   a, int: 1, default: 2); }"),
        ("C7", "typedef int T; int f(void){ return _Generic(unsigned  int  x, int: 1, default: 2); }"),
        ("D2", "typedef int T; int f(void){ return _Generic(T sizeof, int: 1, default: 2); }"),
        ("D3", "typedef int T; int f(void){ return _Generic(T return 1, int: 1, default: 2); }"),
        ("D4", "typedef int T; int f(void){ return _Generic(T(void), int: 1, default: 2); }"),
        ("D5", "typedef int T; int f(void){ return _Generic(T(int), int: 1, default: 2); }"),
        ("D7", "typedef int T; int f(void){ return _Generic(T   +   0, int: 1, default: 2); }"),
        ("D9", "typedef int T; int g(int T){ return _Generic(T + 1, int: 1, default: 2); }"),
        ("D10", "typedef int T; int v = _Generic(T * , int: 1, default: 2);"),
        ("D11", "typedef int T; int f(void){ return _Generic(const T * , int: 1, default: 2); }"),
        ("D12", "typedef int T; int f(void){ return _Generic(0 ? T : 1, int: 1, default: 2); }"),
        ("D13", "typedef int T; int f(void){ return _Generic(T[2], int: 1, default: 2); }"),
        ("D14", "int f(void){ return _Generic(struct { int a; }, int: 1, default: 2); }"),
    ];
    let parity_only: &[(&str, &str)] = &[
        (
            "B4",
            "typedef int T; int f(void){ return _Generic(T int, int: 1, default: 2); }",
        ),
        (
            "B5",
            "typedef int T; int f(void){ return _Generic(T struct S, int: 1, default: 2); }",
        ),
        ("B23", "typedef int T; int f(void){ return _Generic(T }, int: 1, default: 2); }"),
        (
            "B26",
            "typedef int T; int f(void){ return _Generic(T(1), int: 1, default: 2); }",
        ),
        (
            "C5",
            "typedef int T; int f(void){ return _Generic(T	+ 0, int: 1, default: 2); }",
        ),
        ("D1", "typedef int T; int f(void){ return _Generic(T "),
        ("D6", "typedef int T; int f(void){ return _Generic(T(3), int: 1, default: 2); }"),
    ];
    assert_eq!(
        exact.len() + parity_only.len(),
        76,
        "D877: 两档同读的实测 77 形里除掉不归本座的 1 形 = 76，一枚不许掉"
    );
    let legacy_generic_type = !host_gcc_is_15_or_newer();
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d877-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d877-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d877-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                let legacy_gap = legacy_generic_type
                    && matches!(
                        *tag,
                        "A1" | "A6"
                            | "A10"
                            | "A11"
                            | "A12"
                            | "A13"
                            | "A15"
                            | "A19"
                            | "A23"
                            | "A25"
                            | "A26"
                            | "B10"
                            | "B11"
                            | "B12"
                            | "B13"
                            | "B14"
                            | "B15"
                            | "B16"
                            | "B17"
                            | "B19"
                            | "B27"
                            | "B28"
                            | "D4"
                            | "D5"
                            | "D10"
                            | "D11"
                            | "D13"
                            | "D14"
                    );
                let legacy_wording = legacy_generic_type
                    && matches!(
                        *tag,
                        "A2" | "A3"
                            | "A9"
                            | "A16"
                            | "A17"
                            | "A18"
                            | "A20"
                            | "A22"
                            | "A28"
                            | "B1"
                            | "B2"
                            | "B3"
                            | "B6"
                            | "B7"
                            | "B8"
                            | "B9"
                            | "B18"
                            | "B21"
                            | "B22"
                            | "B24"
                            | "B25"
                            | "C1"
                            | "C2"
                            | "C3"
                            | "C4"
                            | "C6"
                            | "C7"
                            | "D2"
                            | "D3"
                            | "D7"
                    );
                if legacy_gap {
                    assert!(
                        out.status.success() && dobj.exists(),
                        "d877 {label} {tag} {mode}: GCC 15 接受的 `_Generic` 类型控制位被 dcc 拒收\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                    assert!(
                        d838_dcc_diags(&ds).is_empty(),
                        "d877 {label} {tag} {mode}: 合法 `_Generic` 类型控制位不应交诊断\n{ds}"
                    );
                } else {
                    assert_eq!(
                        g.status.success(),
                        out.status.success(),
                        "d877 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                    assert_eq!(
                        gobj.exists(),
                        dobj.exists(),
                        "d877 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                    if !out.status.success() {
                        assert!(
                            !dobj.exists() && !d838_dcc_diags(&ds).is_empty(),
                            "d877 {label} {tag} {mode}: dcc 拒收程序时必须无产物并交诊断\n{ds}"
                        );
                    }
                    if strict && !legacy_wording {
                        let mut gv = d838_gcc_diags(&gs);
                        let mut dv = d838_dcc_diags(&ds);
                        gv.retain(|(k, _, _, _)| k != "note" && k != "warning");
                        dv.retain(|(k, _, _, _)| k != "note" && k != "warning");
                        gv.sort();
                        dv.sort();
                        assert_eq!(
                            gv, dv,
                            "d877 {label} {tag} {mode}: 两侧错误整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                        );
                    }
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[test]
fn d895_cross_kind_redeclaration_matches_the_host_gcc_two_modes() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`.work_tmp/st_d895/{forms,forms2,
    // forms3}.tsv` 四十六形两档逐枚比过）。判据：一枚名子在**同一作用域**里换了种类重声明
    // （typedef ↔ 对象 ↔ 函数 ↔ 枚举常量）⇒ 两句：`‘X’ redeclared as different kind of symbol`
    // 点在**新声明符的标识符**上 + `previous declaration|definition of ‘X’ with type …` 点在**先前那枚名子**上。
    // 修前 33 形红线（假收非法程序 + 落产物）；`exact` 组两侧 `rc`/产物/整串（含伴句）都同，
    // `parity` 组只对齐 `rc`/产物（差的那几形是 🔴 `D896` 的「同种类而类型冲突」与 K&R 空参数表在
    // 老档里的拼法）。三形 `E4`/`E11`/`E15` **不进本比对**：前两形是 🔴 `D896`（gcc 硬拒、本站 `rc=0` 落产物），
    // 后一形是 🔴 `D897`（与 typedef 同名的 label 被当表达式读 = 过拒真程序），判据各一枚、别并格。
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("E1", "typedef int T; int T = 1;"),
        ("E2", "int T; typedef int T;"),
        ("E3", "typedef int T; int T;"),
        ("E5", "typedef int T; int f(void){ return T; }"),
        ("E6", "int f(void); typedef int f;"),
        ("E7", "typedef int T; int T(void);"),
        ("E8", "struct S; int S;"),
        ("E9", "enum { T }; typedef int T;"),
        ("E10", "int v; void v(void);"),
        ("E12", "typedef int T; int f(void){ int T = 1; return T; }"),
        ("E13", "typedef int T; int g(int T){ return T; }"),
        ("E14", "typedef int T; struct S { int T; };"),
        ("E16", "int T; int T;"),
        ("E18", "extern int v; typedef int v; int v;"),
        ("E19", "int v; typedef int v; extern int v;"),
        ("E20", "typedef int T; int T, U;"),
        ("F1", "int f(void){ typedef int T; int T = 1; return 0; }"),
        ("F2", "int f(void){ int T = 1; typedef int T; return 0; }"),
        ("F3", "typedef int T; void T(void);"),
        ("F4", "void T(void); typedef int T;"),
        ("F5", "typedef int T; int T[2];"),
        ("F6", "typedef long L; long L = 1;"),
        ("F7", "typedef void FT(void); int FT(void);"),
        ("F8", "typedef int T; struct S { int T; } s;"),
        ("F9", "typedef int T; extern int T, T;"),
        ("F11", "typedef int AA[]; int AA[2];"),
        ("F12", "void f(void); void f(void);"),
        ("F13", "int v; extern int v;"),
        ("F14", "typedef int T; T T = 1;"),
        ("G1", "int v = 1; typedef int v;"),
        ("G2", "void f(void){} typedef int f;"),
        ("G3", "struct S { int a; } s; typedef int s;"),
        ("G4", "int f(void){ typedef int T; { int T = 1; } return 0; }"),
        ("G5", "enum E { A }; typedef int A;"),
        ("G6", "typedef int T; enum T { X };"),
        ("G7", "int v[2]; typedef int v;"),
        ("G8", "typedef int T; T x; int x;"),
        ("G10", "int f(void){ return 0; } typedef int f;"),
        ("G11", "typedef unsigned char U8; U8 U8;"),
        ("G12", "static int v; typedef int v;"),
    ];
    let parity_only: &[(&str, &str)] = &[
        // `G9` 走 parity：`void f();` 那枚**空括号**在 gnu89 档 gcc 拼 `void()`、C23 档拼 `void(void)`（现量），
        // 而本站的 `Type::Func` 没留下「写的是 `(void)` 还是 `()`」那一枚事实（`int f(void)` 两档都 `int(void)`
        // ⇒ 只有空括号那一形分档）⇒ 那一格记 ⚪ `D898`，本座不硬造事实。
        ("G9", "void f(); typedef int f;"),
        ("E17", "typedef struct S { int a; } T; typedef int T;"),
        ("F10", "int v; typedef int v; typedef long v;"),
    ];
    assert_eq!(
        exact.len() + parity_only.len(),
        41 + 2,
        "D895: 四十六形除掉不归本座的 3 形，一枚不许掉"
    );
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d895-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d895-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d895-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d895 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d895 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    gv.sort();
                    dv.sort();
                    assert_eq!(
                        gv, dv,
                        "d895 {label} {tag} {mode}: 两侧整串（含伴句）不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[test]
fn d896_same_kind_redeclaration_with_a_conflicting_type_matches_the_host_gcc_two_modes() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89`（`.work_tmp/st_d896/{forms..forms7}.tsv`
    // 一百零六形两档逐枚比过）。判据：一枚名子在**同一作用域**里以**同一种类**重声明而类型不相容
    // ⇒ 两句：`conflicting types for ‘X’; have ‘NEW’` 点在**新声明符的标识符**上 +
    // `previous declaration|definition of ‘X’ with type …` 点在**先前那一枚名子**上（伴句与
    // 🟢 `D895` 同一枚码、同一份抄本）。修前本站三样都缺：数组/指针/函数那几臂**一句不交**、
    // `rc=0` **落产物**（假收非法程序），标量臂交 `conflicting types for redeclaration of 'X'`
    // （没有 `; have ‘…’`、没有伴句），typedef 臂交 `duplicate typedef 'T'`（`E0005`）或
    // 靠「两边都是整数别名」那格 laxity 静默换账。
    // `exact` 组两侧 `rc`/产物/整串（含伴句）都同；`parity` 组只对齐 `rc`/产物，差的那几形各有户头：
    // 🔴 `D899`（顶层限定符 ⇒ `conflicting type qualifiers`）、🔴 `D900`（`redefinition of ‘X’`）、
    // 🔴 `D901`（static 存储类那一族）、🔴 `D902`（tag 重定义按档位分）、🔴 `D903`（所指那一层的
    // `const`/`volatile` 没进 `Type`）、🔴 `D904`（`char` 与 `signed char` 折成一枚）、
    // 🔴 `D905`（`[]` 与 GNU `int a[0]` 同形）、⚪ `D906`（新那一面写成 typedef 名时 gcc 还追
    // `{aka}`）、⚪ `D907`（`‘S’ defined as wrong kind of tag` 少一句）、⚪ `D908`（第二轮的伴句
    // 与第一轮同码同列同文 ⇒ 被发射器的 `dedup_diags` 合掉）、⚪ `D909`（数组先行那一族 gcc
    // 只问一轮，本站问两轮）。`drop` 组连 `rc`/产物都不齐 ⇒ 全部落在上面这些户头里，一枚不许隐身。
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("H1", "int v; int v[2];"),
        ("H2", "typedef int T; typedef long T;"),
        ("H3", "typedef struct S { int a; } T; typedef int T;"),
        ("H4", "typedef int T; typedef int T;"),
        ("H5", "int v; extern long v;"),
        ("H7", "void f(void); void f(int);"),
        ("H8", "struct S; struct S { int a; }; struct S v; int v;"),
        ("H9", "extern int a[]; int a[3];"),
        ("H10", "int a[3]; extern int a[];"),
        ("H12", "int f(void); int f(void){ return 1; }"),
        ("H15", "int a; int a;"),
        ("H16", "float f; double f;"),
        ("H17", "int *p; long *p;"),
        ("H18", "unsigned u; signed int u;"),
        ("H19", "void g(void); void (*g)(void);"),
        ("H20", "enum E { X }; int X;"),
        ("J1", "int v; int v; int v[2];"),
        ("J2", "int f(void){ int v; long v; return 0; }"),
        ("J3", "int f(void){ int v; { long v; } return 0; }"),
        ("J4", "int v; int f(void){ long v; return 0; }"),
        ("J10", "int f(); int f(void);"),
        ("J11", "int f(int); int f(void);"),
        ("J12", "int f(int a); int f(int b);"),
        ("J13", "int a[3]; int a[2];"),
        ("J14", "int v; long v;"),
        ("J15", "struct S { int a; }; struct S v; struct T { int a; }; struct T v;"),
        ("J16", "typedef unsigned char u8; typedef signed char u8;"),
        ("J17", "int v = 1; int v;"),
        ("J18", "int v; int v = 1;"),
        ("J21", "int v[2]; extern int v;"),
        ("J23", "unsigned long v; unsigned v;"),
        ("J24", "long double v; double v;"),
        ("K3", "int v; unsigned int v;"),
        ("K4", "struct { int a; } v; struct { int b; } v;"),
        ("K5", "int (*p)[3]; int *p;"),
        ("K6", "int (*p)(void); int (*p)(int);"),
        ("K9", "int v[3]; int v[];"),
        ("K10", "int arr[]; extern int arr[5];"),
        ("K11", "struct S { int a; }; struct S v; struct S v;"),
        ("K12", "void f(void); void f(void) {}"),
        ("K13", "int f(int a); int f(int a, int b);"),
        ("K14", "unsigned v; unsigned v;"),
        ("K15", "_Bool v; int v;"),
        ("K16", "long long v; long v;"),
        ("K17", "int v; typeof(int) w;"),
        ("K18", "double v; _Complex double v;"),
        ("K19", "int a[3]; int a[];"),
        ("L1", "typedef int Int; Int x; int x;"),
        ("L4", "typedef int T; T v; int v;"),
        ("L6", "extern int a[]; int a[3];"),
        ("L7", "int f(int a); int f(unsigned a);"),
        ("L11", "int (*p)[3]; int (*p)[4];"),
        ("N1", "int v; long v; int v;"),
        ("N2", "typedef int T; int f(void){ typedef long T; return 0; }"),
        ("N3", "int a[3]; int f(void){ int a[2]; return a[0]; }"),
        ("N4", "int v[2]; int v[2];"),
        ("N5", "void *p; void *p;"),
        ("N6", "int f(void); int f(void); int f(void);"),
        ("N8", "enum E { A }; enum E v; int v;"),
        ("N9", "int (*p)(int, int); int *p;"),
        ("N11", "long f(void); int f(void);"),
        ("N12", "int a[2][3]; int a[3];"),
        ("N13", "int *a[3]; int (*a)[3];"),
        ("P2", "int v; long v; typedef int v;"),
        ("P3", "int v; long v; int f(void){ return v; }"),
        ("P4", "typedef int T; typedef long T; typedef float T;"),
        ("P5", "int v; long v; int v;"),
        ("S2", "void f(void); void f(int);"),
        ("S3", "void f(int); void f(void);"),
        ("S4", "void f(); void f(void);"),
        ("S5", "int g(int); int g();"),
        ("T1", "struct pex_obj { int a; }; extern struct pex_obj *pex_init (int f, const char *p, const char *t); struct pex_obj *pex_init (int f, const char *p, const char *t) { return 0; }"),
        ("T2", "struct so { int a; }; extern struct so *sr (int a, long b, const char *c, const char * const *d, int *e); struct so *sr (int a, long b, const char *c, const char * const *d, int *e) { return 0; }"),
        ("T3", "struct S { int a; }; extern struct S *m (struct S *p); struct S *m (struct S *p) { return p; }"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("H6", "char s[] = \"ab\"; char s[] = \"abcd\";"),
        ("K2", "char v; unsigned char v;"),
        ("K20", "void *p; char *p;"),
        ("L5", "int v; typedef long V; V v;"),
        ("L10", "struct S; struct S v; struct S v;"),
        ("L12", "int v; int v[0];"),
        ("N7", "char *p; char **p;"),
        ("N10", "typedef int T[2]; T v; int v;"),
        ("N14", "struct S { int a; }; struct S v; union S { int a; } v;"),
        ("P1", "int v; long v; float v;"),
        ("P6", "int v[2]; long v; char v;"),
        ("Q1", "int v; long v; char v;"),
        ("Q2", "int v; long v; short v;"),
        ("Q3", "int v[2]; long v; long v;"),
        ("Q4", "int v; long v; unsigned v;"),
        ("Q5", "int v; long v; long v;"),
        ("Q6", "int v; long v; int v[2];"),
        ("S1", "extern char *getwd (char *__buf); extern char *getwd ();"),
    ];
    assert_eq!(
        exact.len() + parity_only.len(),
        74 + 18,
        "D896: 一百零六形除掉 `rc`/产物不齐的 18 形，一枚不许掉"
    );
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d896-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d896-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d896-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d896 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d896 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    gv.sort();
                    dv.sort();
                    assert_eq!(
                        gv, dv,
                        "d896 {label} {tag} {mode}: 两侧整串（含伴句）不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d897_a_label_at_statement_position_beats_a_typedef_name_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("A1", "typedef int T; int f(void){ T: return 1; }"),
        ("A2", "typedef int T; int f(void){ T: ; goto T; return 0; }"),
        ("A3", "typedef int T; int f(void){ goto T; T: return 1; }"),
        ("A4", "typedef int T; int f(void){ T: ; } int g(void){ T: ; return 0; }"),
        ("A5", "typedef struct S S; int f(void){ S: return 1; }"),
        ("A6", "typedef union U { int a; } U; int f(void){ U: return 1; }"),
        ("A7", "enum E { A }; int f(void){ A: return 1; }"),
        ("A8", "int f(int a){ a: return 1; }"),
        ("A9", "typedef int T; int f(void){ int T; T: goto T2; T2: return T; }"),
        ("A10", "typedef int T; int f(void){ if (1) T: return 1; return 0; }"),
        ("A12", "typedef int T; int f(void){ { T: return 1; } return 0; }"),
        ("A13", "typedef int T; int g(void); int f(void){ T: return 1; }"),
        ("B8", "typedef int T; typedef int U; int f(void){ T: U: goto T; }"),
        ("B9", "int f(void){ T: return 1; }"),
        ("B10", "typedef int T[3]; int f(void){ T: return 1; }"),
        ("B11", "typedef int (*T)(void); int f(void){ T: return 1; }"),
        ("C1", "typedef int T; int T(void){ L: return 1; }"),
        ("C2", "typedef int T; int f(void){ T: ; return sizeof(T); }"),
        ("C3", "typedef int T; int f(void){ return (T){0}; }"),
        ("D1", "typedef int T; int f(void){ return T; }"),
        ("D2", "typedef int T; int f(void){ T x = 1; return x; }"),
        ("D3", "typedef int T; int f(void){ T: ; return 1; }"),
        ("D4", "typedef int T; int f(void){ for (;;) T: break; return 1; }"),
        ("D5", "typedef int T; int f(void){ if (0) T: ; goto T; return 0; }"),
        ("D6", "int f(void){ int a; a: goto a; return 0; }"),
        (
            "D7",
            "typedef int T; int f(void){ switch(1){ case 1: T: return 1; } return 0; }",
        ),
        ("D8", "typedef int T; int f(void){ T: T t = 1; return t; }"),
        ("B1", "typedef int T; int f(void){ T: ; T: ; goto T; }"),
        ("B4", "typedef int T; int f(void){ T: T: return 1; }"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("B2", "typedef int T; int f(void){ 1: return 2; }"),
        ("B3", "typedef int T; int f(void){ T ; return 1; }"),
        ("B5", "typedef int T; int f(void){ T :: return 1; }"),
        ("B6", "typedef int T; int f(void){ goto T; return 1; }"),
        ("B7", "typedef int T; int f(void){ T: return 1; goto U; }"),
        ("C4", "typedef int T; int f(void){ T x = (T: 1); return x; }"),
        (
            "A11",
            "typedef int T; int f(int n){ switch(n) T: case 1: return 1; default: return 0; }",
        ),
    ];
    let drop: &[(&str, &str)] = &[];
    assert_eq!(exact.len() + parity_only.len() + drop.len(), 36, "D897: 三十六形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d897-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d897-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d897-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d897 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d897 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    gv.sort();
                    dv.sort();
                    assert_eq!(
                        gv, dv,
                        "d897 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
    // `drop` 组：本枚让路把「该问的」露出来了 ⇒ 钉住**当前的假收**，将来修好 `D911`/`D912` 时
    // 这一组会红着提醒把它搬进 `exact`。
    for (tag, src) in drop {
        for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
            let csrc = dir.join(format!("dcc-d897-drop-{tag}-{mode}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d897-drop-{tag}-{mode}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .args(&flags)
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) =
                run_object_test_flags(&format!("d897-drop-{tag}-{mode}"), src, &flags);
            assert!(
                !g.status.success() && out.status.success() && dobj.exists(),
                "d897 drop {tag} {mode}: gcc 该硬错、本站现在却收 ⇒ 户头见 🔴 `D911`/🔴 `D912`\n src: {src}\n gcc: {gs}"
            );
            fs::remove_file(&csrc).ok();
            fs::remove_file(&gobj).ok();
            fs::remove_file(&dobj).ok();
        }
    }
}

#[expect(dead_code)]
fn d860_d911_d912_label_roster_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("U3", "void f(void){ goto lab2; lab2: ; }"),
        ("U5", "int f(void){ int x = (int)&&lab2; lab2: return x; }"),
        ("U7", "void f(void){ { goto lab2; } lab2: ; }"),
        ("U8", "void f(void){ if (0) goto lab2; return; lab2: ; }"),
        ("U9", "void f(void){ lab2: ; }"),
        ("D3", "void f(void){ a: ; goto a; } void g(void){ a: ; goto a; }"),
        ("D6", "void f(void){ a: ; goto a; } void g(void){ b: ; goto b; }"),
        ("S3", "void f(int n){ switch(n){ default: ; } }"),
        ("S4", "void f(int n){ switch(n){ { default: ; } } }"),
        ("S6", "void f(int n){ switch(n){ case 1: { case 2: ; } } }"),
        ("L1", "int f(void){ return ({ lab: 1; }); }"),
        ("L2", "void f(void){ ({ lab9: ; goto lab9; }); }"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("U1", "void f(void){ goto lab2; }"),
        ("U2", "void f(void){ goto lab3; goto lab2; }"),
        ("U4", "int f(void){ return (int)&&lab2; }"),
        ("U6", "void f(void){ goto lab; } void g(void){ lab: ; }"),
        ("D1", "void f(void){ a: ; a: ; goto a; }"),
        ("D2", "void f(void){ { a: ; } { a: ; } goto a; }"),
        ("D4", "void f(void){ a: ; goto a; a: ; }"),
        ("D5", "typedef int T; void f(void){ T: ; T: ; goto T; }"),
        ("S1", "void f(int n){ default: ; }"),
        ("S2", "void f(int n){ case 1: ; }"),
        ("S5", "void f(int n){ if(n) default: ; }"),
        ("S7", "void f(int n){ switch(n){} default: ; }"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 24, "label 名册：二十四形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d911-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d911-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d911-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d911 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d911 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(
                        gv, dv,
                        "d911 {label} {tag} {mode}: 两侧整串（不含 warning）不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                    );
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d899_top_level_qualifier_conflict_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("Q1", "const int v; int v;"),
        ("Q2", "int v; const int v;"),
        ("Q3", "volatile int v; int v;"),
        ("Q5", "const int v; const int v;"),
        ("Q6", "int v; int v;"),
        ("Q8", "int v; extern const int v;"),
        ("Q9", "const int f(void); int f(void) { return 1; }"),
        ("Q10", "int f(const int x); int f(int x) { return x; }"),
        // 改钉留痕（🔴 `D903` 站）：`Q11`/`Q12` 原在下面的「仍假收」组里当哨兵（所指那一层的 qual
        // 从没进 `Type::Ptr` 的内层 `QualType` ⇒ 比较与伴句都读不到）。那一处装配补上后两枚**整串同读**
        // （`.work_tmp/st_d984/old_d899_d903_gnu{23,89}.jsonl` 现量：`SAME`）⇒ 从哨兵搬进 `exact`。
        ("Q11", "const int *p; int *p;"),
        ("Q12", "int *p; const int *p;"),
        ("Q13", "char v; signed char v;"),
        ("Q14", "int v; unsigned int v;"),
        ("Q18", "_Atomic int v; _Atomic int v;"),
        ("Q19", "const int v = 1; int v = 2;"),
        ("Q20", "volatile int v; const int v;"),
        ("Q22", "struct S { int a; }; const struct S v; struct S v;"),
    ];
    let parity_only: &[(&str, &str)] = &[
        // `Q7`：🟢 `D902` 立起 tag 那一问之后 `rc`/产物已齐（本站交 `redefinition of ‘struct S’` 两句），
        // 仍差 🟢 `D899` 那两句 ⇒ 差文组。
        ("Q7", "const struct S { int a; } v; struct S { int a; } v;"),
        ("Q15", "typedef int T; const T v; T v;"),
        ("Q16", "const int arr[3]; int arr[3];"),
        ("Q17", "int v[3]; const int v[3];"),
        ("Q21", "const int *const p; int *p;"),
    ];
    let still_fake: &[(&str, &str)] = &[("Q4", "_Atomic int v; int v;")];
    assert_eq!(
        exact.len() + parity_only.len() + still_fake.len(),
        22,
        "D899: 二十二形一枚不许掉"
    );
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                // 改钉留痕（🔴 `D919` 站）：`Q9` 在 `gnu89` 档原本要跳过（本站假收，由下面那枚
                // 分档哨兵钉住）⇒ 本座收下后**不再跳**，两档都逐枚比整串。
                // 🔴 `D899` 的 `Q7` **反方向分档**：`gnu89` 档 tag 那两句已把 `rc`/产物对齐（只差顶层
                // qual 那两句），`gnu23` 档却两句都不交 ⇒ 仍假收，由下面那枚哨兵钉住。
                if *tag == "Q7" && mode == "gnu23" {
                    continue;
                }
                let csrc = dir.join(format!("dcc-d899-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d899-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d899-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d899 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d899 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d899 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
    // 仍在假收的形：钉住**当前的错**（gcc 硬错不落产物、本站却收），修好时会红着提醒搬组。
    for (tag, src) in still_fake {
        for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
            let csrc = dir.join(format!("dcc-d899-red-{tag}-{mode}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d899-red-{tag}-{mode}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .args(&flags)
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let (out, dobj) = run_object_test_flags(&format!("d899-red-{tag}-{mode}"), src, &flags);
            assert!(
                !g.status.success() && out.status.success() && dobj.exists(),
                "d899 red {tag} {mode}: gcc 该硬错而本站现在却收（户头见本行注释）\n src: {src}"
            );
            fs::remove_file(&csrc).ok();
            fs::remove_file(&gobj).ok();
            fs::remove_file(&dobj).ok();
        }
    }
    // 🔴 `D899` 的 `Q7`：`gnu23` 档仍假收（顶层 qual 写在**带内联定义的说明符**上时本站不写账）。
    {
        let src = "const struct S { int a; } v; struct S { int a; } v;";
        let flags: Vec<&str> = vec!["-std=gnu23"];
        let csrc = dir.join(format!("dcc-d899-q7-gnu23-{pid}.c"));
        fs::write(
            &csrc,
            format!(
                "{src}
"
            ),
        )
        .expect("write source");
        let gobj = dir.join(format!("dcc-d899-q7-gnu23-{pid}.gcc.o"));
        let g = host_gcc_command()
            .args(&flags)
            .args(["-c", "-o"])
            .arg(&gobj)
            .arg(&csrc)
            .output()
            .expect("gcc -c");
        let (out, dobj) = run_object_test_flags("d899-q7-gnu23", src, &flags);
        assert!(!g.status.success() && out.status.success() && dobj.exists(),
            "d899 Q7 gnu23: gcc 该硬错而本站现在却收（顶层 qual 写在带内联定义的说明符上 ⇒ 🔴 `D899` 残）\n src: {src}");
        fs::remove_file(&csrc).ok();
        fs::remove_file(&gobj).ok();
        fs::remove_file(&dobj).ok();
    }
    // 改钉留痕（🔴 `D919` 站）：这里原本是一枚「钉住当前错」的哨兵 —— `Q9` 在 `gnu89` 档
    // gcc 硬错不落产物而本站收下。本座把**函数 declarator 那一支**的返回 qual 按档收下后，
    // 这一枚形已搬进上面 `exact` 组逐枚比整串（哨兵作废）。**未收的那一枚座位**仍由 🔴 `D919`
    // 在册：`const int (*p)(void); int (*p)(void);`（指针指函数那一支，本站 `gnu89` 档仍收下）——
    // 那一句的读数钉在 `.work_tmp/st_d919/yy_post_gnu89.jsonl` 的 `Y11`，本腿不重复钉同一判据。
    {
        let src = "const int (*p)(void); int (*p)(void);";
        let flags: Vec<&str> = vec!["-std=gnu89"];
        let csrc = dir.join(format!("dcc-d919-y11-gnu89-{pid}.c"));
        fs::write(&csrc, format!("{src}\n")).expect("write source");
        let gobj = dir.join(format!("dcc-d919-y11-gnu89-{pid}.gcc.o"));
        let g = host_gcc_command()
            .args(&flags)
            .args(["-c", "-o"])
            .arg(&gobj)
            .arg(&csrc)
            .output()
            .expect("gcc -c");
        let (out, dobj) = run_object_test_flags("d919-y11-gnu89", src, &flags);
        assert!(!g.status.success() && out.status.success() && dobj.exists(),
            "d919 Y11 gnu89: gcc 该硬错而本站现在却收（指针指函数那一支未收 ⇒ 🔴 `D919` 残面）\n src: {src}");
        fs::remove_file(&csrc).ok();
        fs::remove_file(&gobj).ok();
        fs::remove_file(&dobj).ok();
    }
}

#[expect(dead_code)]
fn d900_two_definitions_of_the_same_name_match_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("R1", "int v = 1; int v = 2;"),
        ("R2", "void f(void) {} void f(void) {}"),
        ("R5", "int v = 1; int v;"),
        ("R6", "int v; int v = 1;"),
        ("R8", "static int v = 1; static int v = 2;"),
        ("R9", "int f(void) {} int f(void) {}"),
        ("R10", "int f(void); int f(void) {}"),
        ("R11", "int f(void) {} int f(void);"),
        ("R12", "const int v = 1; const int v = 2;"),
        ("R14", "int v[2] = {1,2}; int v[2] = {3,4};"),
        ("R15", "int v = 1; int v = 1;"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("R3", "char s[] = \"ab\"; char s[] = \"abcd\";"),
        ("R4", "int v = 1; extern int v = 2;"),
        ("R7", "extern int v = 1; extern int v = 2;"),
        ("R13", "struct S { int a; } v = {1}; struct S { int a; } v = {2};"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 15, "D900: 十五形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d900-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d900-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d900-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d900 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d900 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d900 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d902_tag_defined_twice_in_one_scope_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("G1", "struct S { int a; }; struct S { int a; };"),
        ("G2", "union U { int a; }; union U { int a; };"),
        ("G6", "struct S { int a; }; struct S { int b; };"),
        ("G7", "struct S { int a; }; struct S s; struct S { int a; };"),
        ("G8", "struct S; struct S { int a; }; struct S { int a; };"),
        (
            "G10",
            "void f(void){ struct L { int a; }; } void g(void){ struct L { int a; }; }",
        ),
        ("G11", "struct S { int a; }; struct S { int a; } v;"),
        ("G12", "struct S { int a; } v; struct S { int a; };"),
        ("G13", "struct S { int a; }; typedef struct S S; typedef struct S S;"),
        ("G14", "struct O { struct I { int x; } i; }; struct I { int y; };"),
        ("G15", "struct S { int a; }; const struct S { int a; } w;"),
        ("G16", "union U { int a; }; union U { int a; } u;"),
        ("G18", "struct S { int a; }; struct S { int a; }; struct S { int a; };"),
        ("G3", "enum E { A }; enum E { A };"),
        ("G17", "enum E { A }; enum E e; enum E { A };"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("G4", "struct S { int a; } v; struct S { int a; } v;"),
        ("G5", "typedef struct S { int a; } T; typedef struct S { int a; } T;"),
        ("G9", "void f(void){ struct L { int a; }; struct L { int a; } }"),
    ];
    // 🟢 `D921` 站把 enum 那一族的两形（`G3`/`G17`）收下 ⇒ 搬进 `exact`（两形两档都整串同，
    // 读数 `.work_tmp/st_d921/forms_g.tsv`：`gnu89` 各四句两对、`gnu23` 两侧都收）。
    assert_eq!(exact.len() + parity_only.len(), 18, "D902: 十八形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d902-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d902-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d902-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d902 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d902 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d902 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d901_storage_class_conflict_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("S1", "static int v; int v;"),
        ("S2", "int v; static int v;"),
        ("S3", "static int v; extern int v;"),
        ("S4", "extern int v; static int v;"),
        ("S5", "static int v; static int v;"),
        ("S6", "int v; int v;"),
        ("S7", "static void f(void) {} void f(void) {}"),
        ("S8", "void f(void) {} static void f(void) {}"),
        ("S9", "static int v; int v = 1;"),
        ("S10", "int v; static int v = 1;"),
        ("S11", "void f(void){ static int v; } int v;"),
        ("S12", "static int v; void f(void){ int v = 1; }"),
        ("S13", "extern int v; extern int v;"),
        ("S15", "static int v; int v; static int v;"),
        (
            "S16",
            "int f(void) { static int x; return x; } static int f(void) { return 1; }",
        ),
    ];
    let parity_only: &[(&str, &str)] = &[("S14", "static int v; extern int v = 1;")];
    assert_eq!(exact.len() + parity_only.len(), 16, "D901: 十六形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d901-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d901-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d901-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d901 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d901 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d901 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
    // ⚪ `D920` 的哨兵：`S14` 那一枚 warning 本站当前完全不发 ⇒ 只钉这一格现状；
    // 给那句另立座位时这一枚当场红，提醒把 `S14` 搬回 `exact` 组。
    {
        let src = "static int v; extern int v = 1;";
        let csrc = dir.join(format!("dcc-d901-sent-{pid}.c"));
        fs::write(&csrc, format!("{src}\n")).expect("write source");
        let gobj = dir.join(format!("dcc-d901-sent-{pid}.gcc.o"));
        let g = host_gcc_command()
            .args(["-std=gnu23", "-c", "-o"])
            .arg(&gobj)
            .arg(&csrc)
            .output()
            .expect("gcc -c");
        let gs = String::from_utf8_lossy(&g.stderr).to_string();
        let (_out, dobj) = run_object_test_flags(&format!("d901-sent-{pid}"), src, &["-std=gnu23"]);
        let ds = String::from_utf8_lossy(&_out.stderr).to_string();
        assert_eq!(
            d838_gcc_diags(&gs)
                .iter()
                .filter(|(k, ..)| *k == "warning")
                .count(),
            1,
            "d901 sent: gcc 那句 warning 的数目变了\n gcc: {gs}"
        );
        assert!(
            d838_dcc_diags(&ds).is_empty(),
            "d901 sent: 本站已经发那句了 ⇒ 搬 ⚪ `D920` 并把 `S14` 移进 `exact`：\n dcc: {ds}"
        );
        fs::remove_file(&csrc).ok();
        fs::remove_file(&gobj).ok();
        fs::remove_file(&dobj).ok();
    }
}

#[expect(dead_code)]
fn d923_d924_static_linkage_bookkeeping_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("X1", "static int v; extern int v; int v;"),
        ("X2", "static int v; extern int v;"),
        ("X3", "static int v; extern int v; int v = 1;"),
        ("X4", "extern int v; static int v;"),
        ("X5", "static int v; extern int v; extern int v; int v;"),
        ("X6", "static int v; int v;"),
        ("X7", "static int v; extern long v;"),
        ("X9", "static int v; extern int v; static int v;"),
        ("Y1", "void f(void); static void f(void);"),
        ("Y2", "static void f(void); void f(void);"),
        ("Y3", "static void f(void); void f(void) {}"),
        ("Y4", "void f(void); static void f(void) {}"),
        ("Y5", "void f(void); extern void f(void);"),
        ("Y6", "static inline int f(void){return 1;} int f(void);"),
        ("Y7", "static void f(void); inline void f(void);"),
        ("Y8", "void f(int); static void f(int); void f(int){}"),
        ("Z2", "int v; extern int v; static int v;"),
        ("Z6", "static void f(void); void f(void); static void f(void);"),
        ("Z7", "void f(void); void f(void); static void f(void);"),
        ("Z8", "extern void f(void); static void f(void);"),
        ("Z9", "static void f(void); extern void f(void);"),
        ("Z10", "static void f(void); extern void f(void); void f(void){}"),
        // 本站自家那一格：函数**定义**的注册读声明自己的 `is_static`/`is_extern`（`FuncDecl` 那两枚
        // 事实），不读解析器当下的 `decl_storage` —— 后者要等**体读完**才是值，体里一枚 `static int c;`
        // 会把 `static` 漏到外层那枚函数上（实测旧写法让 🟢 `D712` 那枚相容夹具过拒 ⇒ 牙腿 T4）。
        ("V1", "int vf(void); int vf(void){ static int c; return c; }"),
        ("V2", "static int vf(void); int vf(void){ static int c; return c; }"),
        ("V3", "void vf(void); void vf(void){ static int c; (void)c; }"),
        ("V4", "static int q(void) { static int s; return s; }"),
        (
            "V5",
            "int o(void){ static int k; return k; } int o2(void){ static int k; return k; }",
        ),
        // 🔴 `D927` 站已收的五枚哨兵（块作用域 `static` 函数那一句）⇒ 逐枚搬进 `exact`。
        ("Y9", "int f(void){ static void g(void); } void g(void){}"),
        ("Z3", "void g(void); int f(void){ static void g(void); }"),
        ("Z4", "int f(void){ static void g(void); }"),
        ("Z5", "int f(void){ static int g(void) { return 1; } }"),
        (
            "V6",
            "void p(void); void p(void){ static int z; static void inner(void); z = 1; }",
        ),
        // 🔴 `D925` 站收掉的一枚哨兵：块作用域那枚原型递给文件作用域的 `static` 定义 ⇒ 两句都照问、
        // 伴句点在块里那一枚（实测 `.work_tmp/st_d925/forms.tsv` 两档 SAME）⇒ 按设计搬组，不是迁就读数。
        ("Y10", "int f(void){ void g(void); } static void g(void){}"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("X8", "int v; extern static int v;"),
        ("Z1", "static int v; extern int v = 1; int v;"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 35, "D923/D924: 三十五形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d923-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d923-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d923-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d923 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d923 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d923 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d927_block_scope_static_function_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("B1", "int f(void){ static void g(void); } void g(void){}"),
        ("B2", "void g(void); int f(void){ static void g(void); }"),
        ("B3", "int f(void){ static void g(void); }"),
        ("B4", "int f(void){ static int g(void) { return 1; } }"),
        (
            "B5",
            "void p(void); void p(void){ static int z; static void inner(void); z = 1; }",
        ),
        ("B7", "int f(void){ { static void g(void); } }"),
        ("B8", "int f(void){ extern void g(void); }"),
        ("B9", "int f(void){ void g(void); }"),
        ("B10", "int f(void){ static int v; return v; }"),
        ("B11", "int f(void){ static void (*p)(void); }"),
        ("B12", "int f(void){ register void r(void); }"),
        ("B13", "void g(void) { static void h(void); static void h(void); }"),
        ("B14", "int f(void){ static void g(void) {} return 1; }"),
        ("C1", "int f(void){ _Thread_local void g(void); }"),
        ("C3", "static void g(void);"),
        ("C5", "int f(void){ static void g(void); } int k(void){ static void g(void); }"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("B6", "int f(void){ static void g(void); g(); }"),
        ("C2", "int f(void){ static void g(void); void h(void){ g(); } }"),
        ("C4", "int f(void){ extern static void g(void); }"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 19, "D927: 十九形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d927-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d927-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d927-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d927 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d927 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d927 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d929_a_tag_defined_with_another_kind_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("T1", "struct S { int a; }; enum S { A };"),
        ("T2", "union E { int a; }; enum E { A };"),
        ("T3", "struct S { int a; }; union S { int a; };"),
        ("T4", "union S { int a; }; struct S { int a; };"),
        ("T5", "struct S; union S { int a; };"),
        ("T6", "struct S { int a; }; struct S;"),
        ("T7", "enum E; struct E { int a; };"),
        ("T8", "enum E { A }; struct E { int a; };"),
        ("T9", "struct S { int a; }; struct S v; union S { int a; } v;"),
        ("T10", "union U { int a; }; struct U { int a; } u;"),
        ("T11", "struct S { int a; }; enum S e;"),
        ("T12", "struct S { int a; }; union S { int a; } v;"),
        ("T14", "struct S { int a; }; struct S { int a; }; union S { int a; };"),
        ("T15", "typedef struct S { int a; } S; enum S { A };"),
        ("T16", "struct S { int a; }; void f(void){ union S { int a; } x; }"),
        ("U1", "union S { int a; }; struct S;"),
        ("U2", "struct S; struct S { int a; };"),
        ("U3", "enum E { A }; enum E e;"),
        ("U4", "struct S; union S;"),
        ("U5", "union S { int a; } s; struct S s;"),
        ("U6", "int f(void){ struct S { int a; }; } enum S { A };"),
        ("U7", "struct S { int a; }; int f(void){ union S { int b; } x; }"),
        ("U8", "enum E { A }; int f(void){ enum E { B }; }"),
        ("V1", "struct S; union S; enum S { A };"),
        ("V3", "union S { int a; }; struct S; union S;"),
        ("V4", "struct S { int a; }; struct S; enum S;"),
        ("V5", "struct T { int a; }; typedef struct T T; enum T x;"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("T13", "enum E { A }; enum E { A }; union E { int x; };"),
        ("V2", "struct S { int a; }; int n = sizeof (union S);"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 29, "D929: 二十九形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d929-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d929-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d929-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d929 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d929 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d929 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d921_the_enum_redefinition_faces_match_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("N1", "enum E { A }; enum E { A };"),
        ("N10", "enum E { A }; enum E;"),
        ("N11", "enum E { A }; int A;"),
        ("N12", "enum E { A } ; enum E { A } ; enum E { A } ;"),
        ("N13", "enum E { A }; enum E x = A; enum E { A };"),
        ("N14", "struct S { int a; }; enum S { A };"),
        ("N15", "union E { int a; }; enum E { A };"),
        ("N16", "enum E { A }; enum E { A, A };"),
        ("N2", "enum E { A }; enum E { B };"),
        ("N3", "enum E { A }; enum E e; enum E { A };"),
        ("N4", "enum E; enum E { A };"),
        ("N5", "enum E { A }; enum E { A } v;"),
        ("N6", "enum { A }; enum { A };"),
        ("N7", "enum E { A, B }; enum E { A };"),
        ("N8", "enum E { A = 1 }; enum E { A = 1 };"),
        ("N9", "enum E { A }; enum F { A };"),
        ("P1", "enum E { A }; enum E { A };"),
        ("P2", "enum E { A, B }; enum E { A, B };"),
        ("P3", "enum E { A = 1 }; enum E { A = 1 };"),
        ("P4", "enum E { A = 1, B = A + 1 }; enum E { A = 1, B = A + 1 };"),
        ("P5", "enum E { }; enum E { };"),
        ("P6", "enum E { A }; enum E { A } v;"),
        ("P7", "enum E { A } x; enum E { A } y;"),
        ("P8", "enum E { A }; enum E { A }; enum E { A };"),
        ("Q1", "enum E { A }; enum E { B };"),
        ("Q2", "enum E { A, B }; enum E { A };"),
        ("Q3", "enum E { A, B }; enum E { B, A };"),
        ("Q4", "enum E { A = 1 }; enum E { A = 2 };"),
        ("Q5", "enum E { A }; enum E { A, B };"),
        ("Q6", "enum E { A }; enum E e; enum E { B };"),
        ("Q7", "enum E { A, B }; enum E { A, B, C };"),
        ("Q8", "enum E { A = 1 }; enum E { B = 1 };"),
        ("R1", "enum { A }; enum { A };"),
        ("R10", "enum E { A }; int f(void){ enum E { A }; }"),
        ("R11", "enum E { A, B }; enum F { B };"),
        ("R12", "enum E { A }; enum E { A }; enum F { A };"),
        ("R2", "enum E { A }; enum F { A };"),
        ("R3", "enum E { A }; enum F { B };"),
        ("R4", "enum { A }; enum E { A };"),
        ("R5", "enum E { A }; enum { A };"),
        ("R6", "enum E { A }; enum F { A }; enum G { A };"),
        ("R7", "enum { A, B }; enum { B };"),
        ("R8", "enum E { A }; int f(void){ enum { A }; }"),
        ("R9", "void f(void){ enum E { A }; } void g(void){ enum E { A }; }"),
        ("S1", "enum E; enum E { A };"),
        ("S2", "enum E { A }; enum E;"),
        ("S3", "enum E { A }; int A;"),
        ("S4", "enum E { A }; enum F { B }; enum E x;"),
        ("S5", "enum E { A }; union E { int a; };"),
        ("S6", "enum E { A }; struct E;"),
        ("T1", "struct S { int a; }; struct S { int a; };"),
        ("T2", "enum E { A }; enum E { A }; int f(void){ enum E x; return 0; }"),
        ("K1", "enum E { A }; enum E { };"),
        ("K2", "enum E { }; enum E { A };"),
        ("K3", "enum E { A }; enum E { A }; enum E { };"),
        ("K4", "enum E { };"),
        ("U1", "enum E { A }; enum F { A }; int A;"),
        ("U10", "enum E { A }; enum E { A }; enum { A };"),
        ("U2", "int A; enum E { A }; enum E { A };"),
        ("U4", "enum { A }; int A;"),
        ("U5", "enum { A }; enum E { A }; int B;"),
        ("U6", "enum E { A }; enum E { A }; union E { int a; };"),
        ("U7", "union E { int a; }; enum E { A };"),
        ("U8", "enum E { A }; enum E { A }; struct E { int a; };"),
        ("U9", "enum E { A }; int f(void){ enum E { A }; enum E { A }; return 0; }"),
        ("V1", "enum E { A }; enum E { A, A, A };"),
        ("V2", "enum E { A }; enum E { A = 1, A };"),
        ("V3", "enum E { A = 5, A }; enum E { A = 6 };"),
        ("V4", "enum E { A = 5, A }; enum E { A = 5 };"),
        ("V5", "enum { A }; enum { A, A, A };"),
        ("V6", "enum E { A }; enum E { A, B, B };"),
        ("V7", "enum E { A, A }; enum E { A, A };"),
        ("V8", "enum E { A = 5, A }; enum E { A = 7 };"),
        ("W1", "enum E { A, A };"),
        ("W11", "enum E { A, A }; enum { A };"),
        ("W12", "enum E { A = 1 }; enum E { A = 1 };"),
        ("W13", "enum E { A }; enum E { A };"),
        ("W14", "enum E { A = 0 }; enum E { A = 1 };"),
        ("W15", "enum E { A, B }; enum E { A };"),
        ("W16", "enum E { A, B }; enum E { A, B };"),
        ("W2", "enum E { A }; enum F { A, A };"),
        ("W3", "enum E { A, A }; enum E { A };"),
        ("W5", "enum E { A }; enum E { B, B };"),
        ("W7", "enum E { A, B, B };"),
        ("W8", "enum E { A }; enum E { A, B, A };"),
        ("W9", "enum { A }; enum { A, A };"),
        ("Y1", "enum E { A }; enum E { A }; enum E { A = 1 };"),
        ("Y10", "enum E { A }; enum E { A }; int g(void){ enum E x; return 0; }"),
        ("Y11", "enum { A }; enum { A }; enum { A };"),
        ("Y12", "enum E { A = 1 }; enum { A = 2 };"),
        ("Y13", "enum E { };"),
        ("Y14", "enum E { A }; enum E { A }; enum E { A };"),
        ("Y15", "enum E { A }; typedef enum E T; enum E { A };"),
        ("Y16", "enum E : int { A }; enum E : int { A };"),
        ("Y17", "enum E { A }; enum E { B }; enum E { A };"),
        ("Y2", "enum { A }; enum E { A = 1 };"),
        ("Y3", "enum E { A }; enum { A = 1 };"),
        ("Y4", "enum E { A, A };"),
        ("Y5", "enum E { A }; enum E { A, A };"),
        ("Y7", "int f(void){ enum E { A }; enum E { A }; return 0; }"),
        ("Y8", "int f(void){ enum E { A }; } enum E { A };"),
        ("Y9", "enum E { A }; int f(void){ enum E { A }; return 0; }"),
        ("Z1", "enum E { A, A, A };"),
        ("Z10", "int A; enum E { A };"),
        ("Z12", "enum E { A = 1, B = A }; enum E { A = 1, B = A };"),
        ("Z13", "enum E { A = -1 }; enum E { A = -1 };"),
        ("Z17", "enum E { A }; enum E { A = 0 };"),
        ("Z18", "enum { A }; int f(void){ enum { A }; return 0; }"),
        ("Z19", "enum E { A }; enum G { A }; enum E { A };"),
        ("Z2", "enum E { A, B, A };"),
        ("Z20", "struct S { int A; }; enum E { A };"),
        ("Z3", "enum { A }; enum { A, A };"),
        ("Z4", "enum E { A }; enum E { A, A };"),
        ("Z5", "enum E { A = 1 }; enum E { A = 1, A };"),
        ("Z6", "typedef int A; enum E { A };"),
        ("Z7", "enum E { A }; enum { A }; enum E { A };"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("U3", "enum E { A }; int A; enum E { A };"),
        ("Z15", "enum E { A }; enum E : int { A };"),
        ("Z16", "enum E : int { A }; enum E { A };"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 119, "D921: 在册形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d921-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d921-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d921-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d921 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d921 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d921 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d925_the_declaration_scope_faces_match_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("X1", "int f(void){ void g(void); } void g(int x) {}"),
        ("X10", "int f(void){ { void g(void); } } void g(int x) {}"),
        ("X11", "void g(void); int f(void){ void g(int x); }"),
        ("X12", "void g(void){} int f(void){ void g(int x); }"),
        ("X13", "int f(void){ int v; } int v = 2;"),
        ("X14", "int f(void){ int v; } int v;"),
        ("X15", "int f(void){ void g(void); } static void g(void){}"),
        ("X16", "int f(void){ static void g(void); } void g(void){}"),
        ("X17", "int f(void){ extern void g(void); } static void g(void){}"),
        ("X18", "void g(void); int f(void){ static void g(void); }"),
        ("X19", "int f(void){ void g(void); } int f2(void){ static void g(void); }"),
        ("X2", "int f(void){ void g(void); } void g(void) {}"),
        ("X20", "int f(void){ void g(void); } inline void g(void){}"),
        ("X21", "int f(void){ void g(int x); } void g(int y){}"),
        ("X22", "int f(void){ void g(void); } void (*p)(int) = &g;"),
        ("X23", "struct S { int g; }; int f(void){ void g(void); } void g(int x) {}"),
        ("X24", "int f(void){ void g(void); }"),
        ("X3", "int f(void){ int g(void); } void g(void) {}"),
        ("X4", "int f(void){ void g(int); } void g(void) {}"),
        ("X6", "int f(void){ void g(void); } typedef int g;"),
        ("X7", "int f(void){ void g(void); } int g = 1;"),
        ("X8", "int g; int f(void){ void g(void); }"),
        ("X9", "int f(void){ void g(void); } int f2(void){ void g(int x) {} }"),
        ("AA1", "int f(void){ void g(void); } int f2(void){ void g(int x); }"),
        ("AA2", "int f(void){ void g(void); } int f2(void){ void g(void); }"),
        ("AA3", "int f(void){ void g(void); void g(int x){ (void)x; } }"),
        ("AA4", "int f(void){ void g(int x){ (void)x; } void g(void); }"),
        ("AA5", "int f(void){ { void g(void); } { void g(int x); } }"),
        ("AA6", "int f(void){ { void g(void); } { void g(void); } }"),
        ("AA7", "int f(void){ void g(void); } int f2(void){ void g(int x){ (void)x; } } void g(void){}"),
        ("AA9", "typedef int T; int f(void){ void T(void); }"),
        ("W1", "typedef int g; int f(void){ void g(void); }"),
        ("W10", "typedef int g; int f(void){ int g = 1; (void)g; }"),
        ("W11", "int g; int f2(void){ void g(int x){ (void)x; } }"),
        ("W12", "void f(void){ int g; void g(void); }"),
        ("W13", "void f(void){ void g(void); int g; }"),
        ("W15", "struct S { int g; }; int f(void){ void g(void); }"),
        ("W2", "int f(void){ void g(void); } typedef int g;"),
        ("W3", "enum E { g }; int f(void){ void g(void); }"),
        ("W4", "int f(void){ void g(void); } enum E { g };"),
        ("W5", "int f2(void){ void g(int x){ (void)x; } } int f(void){ void g(void); }"),
        ("W6", "void g(void); int f2(void){ void g(int x){ (void)x; } }"),
        ("W8", "int f(void){ void g(void); } int f2(void){ void g(int x){ (void)x; } }"),
        ("W9", "int f(void){ void g(void); } static int g;"),
        ("Y1", "void g(void); typedef int g;"),
        ("Y10", "int f(void){ void g(void); } void g(void);"),
        ("Y11", "int f(void){ void g(void); } int h(void){ void g(int x); }"),
        ("Y12", "void g(void); int f(void){ void g(void); } void g(int x) {}"),
        ("Y13", "int f(void){ int v = 1; } int v = 2;"),
        ("Y15", "int f(void){ static void g(void); } static void g(void){}"),
        ("Y16", "int f(void){ void g(void); } void g(void) {} int f2(void){ void g(int x); }"),
        ("Y17", "int g; int f(void){ extern int g; }"),
        ("Y18", "int f(void){ extern int g; } int g;"),
        ("Y19", "int f(void){ void g(void); } struct g { int a; };"),
        ("Y2", "int f(void){ void g(void); } typedef int g;"),
        ("Y20", "union U; int f(void){ void U(void); }"),
        ("Y3", "int f(void){ void g(void); } static int g;"),
        ("Y4", "static int g; int f(void){ void g(void); }"),
        ("Y6", "int f(void){ extern void g(void); } void g(int x) {}"),
        ("Y7", "int f(void){ void g(void); } __attribute__((unused)) void g(void){}"),
        ("Y8", "int f(void){ void g(int); void g(void); }"),
        ("Y9", "int f(void){ void g(void); void g(int x); }"),
        ("Z1", "char *index(const char *s, int c); int f(void){ unsigned int index = 7; (void)index; return 0; }"),
        ("Z10", "void f(void){ void g(void); } static void g(void){}"),
        ("Z11", "int f(void); void h(void){ int v; } "),
        ("Z12", "void f(void){ typedef int T; } typedef int T;"),
        ("Z13", "typedef int T; void f(void){ typedef int T; }"),
        ("Z14", "void f(void){ struct S { int a; }; struct S { int b; }; }"),
        ("Z15", "int f(void){ void g(void); } void g(void) {}"),
        ("Z16", "void g(void); int f(void){ void g(int); }"),
        ("Z17", "void g(int); int f(void){ void g(void); }"),
        ("Z18", "void g(void); int f(void){ extern void g(int); }"),
        ("Z19", "int v; void f(void){ extern int v; }"),
        ("Z2", "char *index(const char *s, int c); int f(void){ char *basename = \"m\"; (void)basename; return 0; }"),
        ("Z20", "static int v; void f(void){ int v; }"),
        ("Z3", "int g; void f(void){ void g(void); }"),
        ("Z4", "int g(void); void f(void){ int g = 1; (void)g; }"),
        ("Z5", "void f(void){ void g(void); } int g;"),
        ("Z6", "void f(void){ int g; } void g(void);"),
        ("Z7", "void g(void); void f(void){ int g[2]; (void)g; }"),
        ("Z8", "int g; void f(void){ int g; }"),
        ("Z9", "void f(void){ void g(void); } void g(int x) {}"),
        // 🔴 `D936` 站收掉的一枚哨兵（块作用域那枚声明不再抹掉文件作用域那一位）⇒ 按设计搬组。
        ("Y14", "int v = 1; int f(void){ int v = 2; } int v = 3;"),
        // 🟢 `D937` 站收掉的一枚哨兵（存储类写在类型之后 ⇒ 本站不再把 `typedef` 当名字位读）⇒ 按设计搬组。
        ("W14", "int f(void){ void g(void); } void typedef g;"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("X25", "void g(char *); int f(void){ void g(void); } void g(char *s){}"),
        ("X5", "int f(void){ void g(void); } void g(void){} void g(int x){}"),
        ("AA8", "int f(void){ void g(void); } int g; int h(void){ void g(void); }"),
        ("W7", "void f(void){ void g(void){} void g(int x){ (void)x; } }"),
        ("Y5", "int f(void){ void g(void); } int g2(void){ return sizeof g; }"),
    ];
    // 第三列那一面（loose/strict）随 `W14` 搬组一并撤掉：在册八十九形现在全同档 ⇒ 不留空臂。
    assert_eq!(exact.len() + parity_only.len(), 89, "D925: 在册形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d925-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d925-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d925-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d925 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d925 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d925 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d936_the_roster_faces_match_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("R1", "int v = 1; int f(void){ int v = 2; } int v = 3;"),
        ("R11", "void f(void){ static int v = 1; } int v = 2;"),
        ("R12", "void f(void){ static int v = 1; } static int v = 2;"),
        ("R13", "int v = 1; int f(void){ int v = 2; return v; } int g(void){ return v; }"),
        ("R14", "int f(void){ int v = 1; } int v = 2;"),
        ("R15", "int v = 1; int f(void){ extern int v; } int v = 2;"),
        ("R16", "enum E { A }; int f(void){ int A = 1; } enum E { A };"),
        ("R17", "int v; int f(void){ int v; } int f2(void){ long v; } int v;"),
        (
            "R2",
            "int v = 1; int f(void){ int v = 2; } int g(void){ int v = 3; } int v = 4;",
        ),
        ("R3", "int v; int f(void){ int v = 1; } int v = 2;"),
        ("R4", "static int v = 1; int f(void){ static int v = 2; } int v = 3;"),
        ("R5", "typedef int T; int f(void){ typedef int T; } typedef long T;"),
        ("R6", "int v[2]; int f(void){ int v; } int v[3];"),
        ("R7", "int v = 1; void f(void){ int v; } void g(void){ int v; } int v = 2;"),
        ("R8", "int f(void); int h(void){ int f(void); } int f(void) {}"),
        ("S10", "int v; int f(void){ int v = 1; }"),
        ("S11", "static int v = 1; int f(void){ int v = 2; } int v = 3;"),
        ("S12", "int v = 1; int f(void){ int v = 2; } int v;"),
        ("S13", "void f(void){ int v = 1; } void f2(void){ int v = 2; } int v = 3;"),
        ("S14", "int v = 1; int f(void){ char v; } int v = 2;"),
        ("S15", "int v[2]; int f(void){ int v[3]; } int v[2];"),
        ("S16", "int v = 1; int f(void){ int v; } int v = 2;"),
        ("S3", "int f(void){ int v = 1; { int v = 2; } int v = 3; }"),
        ("S4", "int f(void){ int v = 1; { int v = 2; } }"),
        ("S5", "const int v = 1; int f(void){ const int v = 2; } int v = 3;"),
        ("S6", "int v = 1; int f(void){ int v = 2; } extern int v;"),
        ("S7", "int v = 1; int f(void){ static int v = 2; } int v = 3;"),
        ("S8", "typedef int T; int f(void){ typedef long T; } typedef short T;"),
        ("S9", "int f(void){ int v = 1; } int g(void){ int v = 2; } int v = 3;"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("R10", "char s[] = \"ab\"; int f(void){ char s[] = \"cd\"; } char s[] = \"ef\";"),
        ("R9", "int v = 1; int f(void){ int v = 2; } long v = 3;"),
        ("S1", "int v = 1; long v = 2;"),
        ("S2", "int v = 1; int f(void){ int v = 2; } long v = 3;"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 33, "D936: 在册形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d936-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d936-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d936-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d936 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d936 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d936 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d937_the_storage_class_after_the_type_faces_match_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("T1", "void typedef g;"),
        ("T10", "char typedef *q;"),
        ("T11", "void typedef g, h;"),
        ("T13", "enum E typedef g;"),
        ("T14", "int typedef f(void);"),
        ("T16", "long typedef long u;"),
        ("T17", "int f(void){ void g(void); } void typedef g;"),
        ("T2", "typedef void g;"),
        ("T3", "void typedef *p;"),
        ("T4", "int typedef g;"),
        ("T5", "unsigned typedef g;"),
        ("T6", "const typedef int g;"),
        ("T9", "struct S typedef g;"),
        ("B1", "int static x;"),
        ("B11", "struct S { int a; } typedef S;"),
        ("B12", "unsigned int typedef u;"),
        ("B13", "int typedef f(void);"),
        ("B14", "void typedef f2(void);"),
        ("B18", "_Bool typedef b;"),
        ("B19", "double typedef d;"),
        ("B2", "int extern x;"),
        ("B3", "int register x;"),
        ("B4", "int auto x;"),
        ("B5", "int typedef x;"),
        ("B6", "int _Thread_local x;"),
        ("B7", "int const x;"),
        ("B8", "volatile int const x;"),
        ("B9", "int const volatile x;"),
        ("M1", "void typedef g;"),
        ("M2", "int typedef x;"),
        ("M3", "int _Thread_local x2;"),
        ("M4", "int auto x3;"),
        ("M5", "struct S { int a; } typedef S2;"),
        ("U1", "int typedef g; g x;"),
        ("U11", "int auto x;"),
        ("U12", "char typedef *q; char c; q p = &c;"),
        ("U13", "enum E typedef g; g e;"),
        ("U14", "int typedef g;"),
        ("U15", "long typedef long u; u v;"),
        ("U16", "double typedef d; d arr[2];"),
        ("U2", "int typedef g; int y = g;"),
        ("U3", "int typedef g; g x = 1; int s = sizeof(g);"),
        ("U4", "void typedef g; g *p;"),
        ("U5", "struct S { int a; } typedef S; S s; int t = sizeof(s.a);"),
        ("U6", "int typedef f(void); f *p;"),
        ("U7", "int typedef x; int x;"),
        ("U8", "void typedef g, h; g a; h b;"),
        ("U9", "unsigned typedef u; u v = 1;"),
        ("X1", "typedef int T; T _Thread_local f(void);"),
        ("X2", "int _Thread_local g(void);"),
        ("X3", "int static h(void);"),
        ("X4", "int extern i(void);"),
        ("X5", "int register j(void);"),
        ("X6", "typedef int T; T static k(void);"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("T12", "typedef int typedef T;"),
        ("T15", "void typedef;"),
        ("T18", "_Typedef_ void g;"),
        ("T19", "void _Typedef_ g;"),
        ("T20", "typedef const typedef int T;"),
        ("T7", "typedef typedef g;"),
        ("T8", "static typedef int g;"),
        ("B10", "char * typedef p;"),
        ("B15", "int x, typedef y;"),
        ("B16", "int static typedef x2;"),
        ("B17", "int static static x3;"),
        ("B20", "void typedef;"),
        ("M6", "typedef typedef g2;"),
        ("U10", "int typedef x = 1;"),
    ];
    assert_eq!(
        exact.len() + parity_only.len(),
        68,
        "D937: 在册形一枚不许掉（🟢 `D939` 站把 `U10` 从红线挪进 exact ⇒ 零枚红线）"
    );
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d937-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d937-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d937-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d937 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d937 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d937 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d937_the_storage_class_after_a_keyword_or_typedef_name_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("Z1", "int const auto x;"),
        ("Z14", "int typedef g; int f(void){ return sizeof (g); }"),
        ("Z15", "_Bool typedef b; b x = 1;"),
        ("Z2", "int auto const x;"),
        ("Z5", "long auto x;"),
        ("Z6", "struct S { int a; } auto s;"),
        ("Z7", "enum E { A } auto e;"),
        ("Z8", "long typedef T2;"),
        ("Z9", "unsigned int typedef T6;"),
        ("W1", "_Bool typedef b;"),
        ("W2", "_Bool typedef b; b x;"),
        ("W3", "char typedef c2; c2 x;"),
        ("W4", "_Bool typedef b; int y;"),
        ("W6", "_Bool typedef b; _Bool z;"),
        ("Y1", "int _Thread_local v;"),
        ("Y10", "void _Thread_local f(void);"),
        ("Y11", "int __thread w;"),
        ("Y2", "int _Thread_local v = 1;"),
        ("Y3", "int _Thread_local *p;"),
        ("Y4", "long _Thread_local v;"),
        ("Y5", "typedef int T; T _Thread_local tv;"),
        ("Y6", "typedef int T; T static tv;"),
        ("Y7", "typedef int T; T register tv;"),
        ("Y8", "typedef int T; T typedef tv;"),
        ("Y9", "int _Thread_local f(void) { return 0; }"),
        // 🟢 `D941` 站搬来的一枚（限定符夹在类型与存储类之间，修前本站拒 ⇒ 红线）。
        ("Z13", "void const typedef g;"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("Z10", "typedef int typedef T7 x;"),
        ("Z11", "int static auto x;"),
        ("Z12", "int auto typedef x;"),
        ("Z3", "int typedef T7 x;"),
        ("Y12", "int thread_local x;"),
    ];
    assert_eq!(exact.len() + parity_only.len() + 2, 33, "D937 第二腿: 在册形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d937b-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d937b-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d937b-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d937b {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d937b {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d937b {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
    // 两枚红线**都已收**（🟢 `D942` ⇒ 「一句硬错、不落产物」；🟢 `D943` ⇒ `bool` 按档识别后同 `rc=1` 不落产物）：
    // 撤掉这一站的排水它们会换成另一组差文。
    for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
        let (out, dobj) =
            run_object_test_flags(&format!("d937b-d942-{mode}"), "int __auto_type x = 1;", &flags);
        let text = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            !out.status.success() && !dobj.exists(),
            "D942 [{mode}]: 已收 ⇒ 应 rc=1 不落产物\n dcc: {text}"
        );
        assert!(
            text.contains("two or more data types in declaration specifiers"),
            "D942 [{mode}]: 少了 gcc 那一句\n dcc: {text}"
        );
        fs::remove_file(&dobj).ok();
        // 🟢 `D943`：`gnu89` 那一档里 `bool` 不是关键字 ⇒ 这一形现在两侧同档（gcc `1:5 expected ‘;’ before
        // ‘typedef’`、`rc=1` **不落产物**；本站走「普通标识符 + 未知类型名」那一条路，同 `rc=1` 不落产物）。
        // 句面那句的措辞差（`unknown type name ‘bool’` ↔ `unknown type or typedef 'bool'`）另户登记、本枚不认领。
        if mode == "gnu89" {
            let (out, dobj) = run_object_test_flags(
                &format!("d937b-d943-{mode}"),
                "bool typedef b3; b3 x;",
                &flags,
            );
            let text = String::from_utf8_lossy(&out.stderr).to_string();
            assert!(
                !out.status.success() && !dobj.exists(),
                "D943 [{mode}]: `bool` 按档识别之后应 rc=1 不落产物\n dcc: {text}"
            );
            fs::remove_file(&dobj).ok();
        }
    }
}

#[expect(dead_code)]
fn d941_the_qualifier_between_type_and_storage_class_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("Q1", "void const typedef g;"),
        ("Q10", "void const *p;"),
        ("Q11", "void const v;"),
        ("Q12", "_Bool const v2;"),
        ("Q13", "int const typedef g; g x;"),
        ("Q14", "typedef const void g;"),
        ("Q2", "void volatile typedef g;"),
        ("Q3", "void const static x;"),
        ("Q4", "void const extern x;"),
        ("Q5", "_Bool const typedef b;"),
        ("Q6", "char const typedef c;"),
        ("Q7", "int const typedef g;"),
        ("Q8", "int const volatile typedef g;"),
    ];
    let parity_only: &[(&str, &str)] = &[("Q9", "void restrict typedef g;")];
    assert_eq!(exact.len() + parity_only.len(), 14, "D941: 在册形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d941-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d941-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d941-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d941 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d941 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d941 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d939_a_declarator_with_an_initializer_under_a_written_typedef_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("P1", "int typedef x = 1;"),
        ("P2", "void typedef v = 1;"),
        ("P3", "char typedef c = 1;"),
        ("P5", "int typedef arr[2] = {1,2};"),
        ("P6", "int typedef x = 1, y = 2;"),
        ("R1", "int typedef x = 1;"),
        ("R14", "int typedef arr[2] = {1,2};"),
        ("R15", "int typedef x = 1, y = 2;"),
        ("R16", "void typedef v = 1;"),
        ("R7", "const int typedef x = 1;"),
        ("R8", "unsigned typedef x = 1;"),
        ("S1", "int typedef x = 1;"),
        ("S12", "int typedef x = 1, y;"),
        ("S2", "void typedef v = 1;"),
        ("S3", "char typedef c = 1;"),
        ("S5", "int typedef arr[2] = {1,2};"),
        ("S6", "int typedef x = 1, y = 2;"),
        ("S8", "int typedef *p = 0;"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("P4", "struct S { int a; } typedef s = (struct S){1};"),
        ("R10", "  typedef int z = 1;"),
        ("R11", "struct S { int a; } typedef s = (struct S){1};"),
        ("R12", "union U { int a; } typedef u = 1;"),
        ("R13", "typedef struct S { int a; } t = (struct S){1};"),
        ("R2", "typedef int x = 1;"),
        ("R3", "struct S { int a; } typedef s = 1;"),
        ("R4", "struct S { int a; }; struct S typedef s = 1;"),
        ("R5", "enum E { A } typedef e = 1;"),
        ("R6", "int q; int typedef x = 1;"),
        ("R9", "typedef int y[2] = {1,2};"),
        ("S10", "void q(void){ int typedef x = 1; }"),
        ("S11", "enum E { A } typedef e = 1;"),
        ("S13", "typedef int y[2] = {1,2};"),
        ("S14", "typedef char *p = 0;"),
        ("S15", "static typedef int s2 = 1;"),
        ("S16", "typedef int f2(void) = 1;"),
        ("S4", "struct S { int a; } typedef s = (struct S){1};"),
        ("S7", "typedef int x = 1;"),
        ("S9", "int typedef f(void) = 1;"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 38, "D939: 在册形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d939-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d939-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d939-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d939 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d939 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d939 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d942_the_deduced_type_specifier_written_after_an_eaten_type_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("H1", "int __auto_type x = 1;"),
        ("H11", "int auto x = 1;"),
        ("H12", "long auto x;"),
        ("H13", "int __auto_type *p = 0;"),
        ("H14", "void f(void){ int __auto_type x = 1; }"),
        ("H15", "unsigned long __auto_type w = 1;"),
        ("H16", "int typedef __auto_type x = 1;"),
        ("H2", "__auto_type x = 1;"),
        ("H3", "int __auto_type x;"),
        ("H4", "char __auto_type y = 1;"),
        ("H5", "unsigned __auto_type u = 1;"),
        ("H6", "void __auto_type v = 1;"),
        ("H7", "int __auto_type f(void) { return 1; }"),
        ("H9", "int __auto_type x = 1, y = 2;"),
        ("I1", "unsigned short __auto_type x = 1;"),
        ("I10", "void f(void){ unsigned __auto_type x = 1; }"),
        ("I11", "int __auto_type x = 1; int y;"),
        ("I13", "unsigned __auto_type u = 1, v = 2;"),
        ("I2", "long unsigned __auto_type x = 1;"),
        ("I3", "signed __auto_type x = 1;"),
        ("I4", "short __auto_type x = 1;"),
        ("I5", "long __auto_type x = 1;"),
        ("I6", "unsigned int __auto_type x = 1;"),
        ("I7", "const __auto_type x = 1;"),
        ("I8", "unsigned __auto_type x;"),
        ("I9", "long long __auto_type x = 1;"),
        ("J2", "_Bool __auto_type x = 1;"),
        ("J3", "int __auto_type __auto_type x = 1;"),
        ("J5", "const __auto_type x = 1;"),
        ("J6", "float __auto_type x = 1;"),
        ("J7", "long double __auto_type x = 1;"),
        ("J8", "__auto_type const x = 1;"),
        ("K1", "__auto_type x = 1;"),
        ("K10", "struct S { int a; }; __auto_type p = 0;"),
        ("K11", "__auto_type y = 1;"),
        ("K12", "static __auto_type s = 1;"),
        ("K2", "__auto_type y = 1, z = 2;"),
        ("K3", "const __auto_type x = 1;"),
        ("K4", "__auto_type const x = 1;"),
        ("K5", "int auto x = 1;"),
        ("K6", "long auto x;"),
        ("K8", "void g(void){ __auto_type x = 1; }"),
        ("K9", "__auto_type a = 1; int b;"),
        ("M2_1", "_Complex __auto_type x = 1;"),
        ("M2_10", "_Atomic int __auto_type x = 1;"),
        ("M2_11", "const _Atomic __auto_type x = 1;"),
        ("M2_12", "int __auto_type x;"),
        ("M2_14", "register __auto_type x = 1;"),
        ("M2_15", "_Thread_local __auto_type x = 1;"),
        ("M2_16", "signed short __auto_type x = 1;"),
        ("M2_17", "long __auto_type x = 1;"),
        ("M2_18", "short __auto_type x = 1;"),
        ("M2_19", "unsigned long long __auto_type x = 1;"),
        ("M2_2", "float _Complex __auto_type x = 1;"),
        ("M2_20", "char unsigned __auto_type x = 1;"),
        ("M2_5", "__extension__ __auto_type x = 1;"),
        ("M2_6", "__extension__ int __auto_type x = 1;"),
        ("M2_7", "typeof(int) __auto_type x = 1;"),
        ("M2_8", "__typeof__(int) __auto_type x = 1;"),
        ("M2_9", "typeof(int) y; int __auto_type x = 1;"),
        ("M3_1", "double _Complex __auto_type x = 1;"),
        ("M3_11", "typeof(char) __auto_type y = 1;"),
        ("M3_12", "__typeof(int) __auto_type x = 1;"),
        ("M3_13", "typeof(long long) __auto_type x = 1;"),
        ("M3_14", "typeof(_Complex double) __auto_type x = 1;"),
        ("M3_15", "_Atomic(int) __auto_type x = 1;"),
        ("M3_16", "typeof(int) __auto_type x;"),
        ("M3_17", "typeof(int) __auto_type x = 1, y = 2;"),
        ("M3_18", "void f(void) { typeof(int) __auto_type x = 1; }"),
        ("M3_19", "_Complex __auto_type x;"),
        ("M3_2", "float _Complex __auto_type x = 1;"),
        ("M3_20", "double _Complex __auto_type x;"),
        ("M3_3", "long double _Complex __auto_type x = 1;"),
        ("M3_4", "__complex__ double __auto_type x = 1;"),
        ("M3_5", "_Complex double __auto_type x = 1;"),
        ("M3_6", "unsigned _Complex __auto_type x = 1;"),
        ("M4_1", "long _Complex __auto_type x = 1;"),
        ("M4_11", "typeof(int) auto x = 1;"),
        ("M4_12", "_Atomic(int) auto x = 1;"),
        ("M4_13", "__extension__ typeof(int) __auto_type x = 1;"),
        ("M4_14", "typeof(typeof(int)) __auto_type x = 1;"),
        ("M4_15", "_Atomic __auto_type x = 1;"),
        ("M4_16", "typeof(int *) __auto_type x = 0;"),
        ("M4_17", "_Complex double __auto_type x;"),
        ("M4_18", "short _Complex __auto_type x = 1;"),
        ("M4_19", "typeof(int) __auto_type x = 1;"),
        ("M4_2", "signed _Complex __auto_type x = 1;"),
        ("M4_20", "unsigned long _Complex __auto_type x = 1;"),
        ("M4_3", "_Complex signed __auto_type x = 1;"),
        ("M4_4", "_Complex unsigned __auto_type x = 1;"),
        ("M4_5", "_Complex long __auto_type x = 1;"),
        ("M4_6", "__complex __auto_type x = 1;"),
        ("M4_7", "__complex__ __auto_type x = 1;"),
        ("M4_8", "unsigned __complex__ __auto_type x = 1;"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("H10", "struct S { int a; } __auto_type s = 1;"),
        ("H8", "__auto_type int x = 1;"),
        ("I12", "__auto_type auto x = 1;"),
        ("I14", "struct S { int a; }; struct S __auto_type s = 1;"),
        ("I15", "enum E { A } __auto_type e = 1;"),
        ("I16", "typedef int T; T __auto_type x = 1;"),
        ("J1", "bool __auto_type x = 1;"),
        ("J4", "__auto_type __auto_type x = 1;"),
        ("K7", "__auto_type f(void) { return 1; }"),
        ("M2_13", "auto __auto_type x = 1;"),
        ("M2_3", "_Imaginary __auto_type x = 1;"),
        ("M2_4", "double _Imaginary __auto_type x = 1;"),
        ("M3_10", "typeof(int *) __auto_type x = 1;"),
        ("M3_7", "_Imaginary float __auto_type x = 1;"),
        ("M3_8", "float _Imaginary __auto_type x = 1;"),
        ("M3_9", "double _Imaginary __auto_type x = 1;"),
        ("M4_10", "float _Imaginary __auto_type x;"),
        ("M4_9", "_Imaginary __auto_type x;"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 112, "D942: 在册形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d942-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d942-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d942-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d942 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d942 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d942 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d943_the_bool_spelling_is_a_type_keyword_only_from_c23_and_matches_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[("L7", "_Bool B;")];
    let parity_only: &[(&str, &str)] = &[
        ("AC20", "bool b;"),
        ("AC21", "_Bool b; bool c;"),
        ("L1", "bool b;"),
        ("L12", "bool b = 1; int f(void){ return b; }"),
        ("L13", "_Bool b; bool c;"),
        ("L14", "int arr[bool];"),
        ("L16", "bool (*fp)(void);"),
        ("L17", "void g(void) { bool b = 1; }"),
        ("L18", "typedef bool B2;"),
        ("L2", "bool b = 1;"),
        ("L20", "_Bool f(bool b) { return b; }"),
        ("L21", "bool _Bool b;"),
        ("L22", "struct S { bool : 1; };"),
        ("L23", "bool b, c = 1;"),
        ("L24", "extern bool b; bool b = 1;"),
        ("L25", "void g(void){ if (bool) {} }"),
        ("L27", "bool f(void) { return 0; }"),
        ("L3", "void f(bool b);"),
        ("L4", "struct S { bool b; };"),
        ("L5", "bool typedef b3; b3 x;"),
        ("L9", "int main(void){ return bool; }"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 22, "D943: 在册形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d943-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(
                    &csrc,
                    format!(
                        "{src}
"
                    ),
                )
                .expect("write source");
                let gobj = dir.join(format!("dcc-d943-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d943-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d943 {label} {tag} {mode}: rc 档不同
 src: {src}
 gcc: {gs}
 dcc: {ds}"
                );
                assert_eq!(
                    gobj.exists(),
                    dobj.exists(),
                    "d943 {label} {tag} {mode}: 产物在不在不同
 src: {src}
 gcc: {gs}
 dcc: {ds}"
                );
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(
                        gv, dv,
                        "d943 {label} {tag} {mode}: 两侧整串不同
 src: {src}
 gcc: {gs}
 dcc: {ds}"
                    );
                }
                fs::remove_file(&csrc).ok();
                fs::remove_file(&gobj).ok();
                fs::remove_file(&dobj).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d957_the_constexpr_and_nullptr_spellings_match_the_host_gcc_two_modes() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[("AC14", "void *p = nullptr;")];
    let parity_only: &[(&str, &str)] = &[
        ("AC1", "constexpr int x = 1;"),
        ("AC2", "int f(void){ constexpr int y = 2; return y; }"),
        ("AC3", "constexpr int arr[2] = {1, 2};"),
        ("AC5", "constexpr auto x = 1;"),
        ("AC6", "constexpr static int x = 1;"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 6, "D957: 池子六形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d957-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d957-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d957-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d957 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d957 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d957 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                for pp in [&csrc, &gobj, &dobj] {
                    fs::remove_file(pp).ok();
                }
            }
        }
    }
}

#[expect(dead_code)]
fn d904_char_signed_char_and_unsigned_char_are_three_types_both_rulers() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let exact: &[(&str, &str)] = &[
        ("Z1", "char v; signed char v;"),
        ("Z2", "signed char v; char v;"),
        ("Z3", "char v; unsigned char v;"),
        ("Z4", "unsigned char v; char v;"),
        ("Z5", "char v; char v;"),
        ("Z6", "signed char v; signed char v;"),
        ("Z7", "void *p; char *p;"),
        ("Z8", "char *p; signed char *p;"),
        ("Z9", "char s[] = \"ab\"; char s[] = \"abcd\";"),
        ("Z11", "char c; signed char c = 1;"),
        ("Z12", "char v[2]; signed char v[3];"),
        ("Z15", "char f(void); signed char f(void);"),
        ("Z16", "unsigned char v; signed char v;"),
        ("Z17", "char v; _Bool v;"),
        ("Z18", "char v; int v;"),
        ("Z19", "signed char v; int v;"),
    ];
    let parity_only: &[(&str, &str)] = &[
        ("Z10", "char s[] = \"ab\"; signed char s[] = \"abcd\";"),
        ("Z13", "typedef char C; C v; signed char v;"),
        ("Z14", "typedef signed char S; S v; char v;"),
        ("Z20", "char v; const signed char v;"),
    ];
    assert_eq!(exact.len() + parity_only.len(), 20, "D904 甲面：二十形一枚不许掉");
    for (label, cases, strict) in [("exact", exact, true), ("parity", parity_only, false)] {
        for (tag, src) in cases {
            for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
                let csrc = dir.join(format!("dcc-d904a-{label}-{tag}-{mode}-{pid}.c"));
                fs::write(&csrc, format!("{src}\n")).expect("write source");
                let gobj = dir.join(format!("dcc-d904a-{label}-{tag}-{mode}-{pid}.gcc.o"));
                let g = host_gcc_command()
                    .args(&flags)
                    .args(["-c", "-o"])
                    .arg(&gobj)
                    .arg(&csrc)
                    .output()
                    .expect("gcc -c");
                let gs = String::from_utf8_lossy(&g.stderr).to_string();
                let (out, dobj) =
                    run_object_test_flags(&format!("d904a-{label}-{tag}-{mode}"), src, &flags);
                let ds = String::from_utf8_lossy(&out.stderr).to_string();
                assert_eq!(
                    g.status.success(),
                    out.status.success(),
                    "d904 甲 {label} {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(),
                    "d904 甲 {label} {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                if strict {
                    let mut gv = d838_gcc_diags(&gs);
                    let mut dv = d838_dcc_diags(&ds);
                    gv.retain(|(k, _, _, _)| k != "warning");
                    dv.retain(|(k, _, _, _)| k != "warning");
                    assert_eq!(gv, dv, "d904 甲 {label} {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}");
                }
                for pp in [&csrc, &gobj, &dobj] {
                    fs::remove_file(pp).ok();
                }
            }
        }
    }
    // 乙面：取值尺（两侧各建、各链、各跑，比退出码）。`None` = 建不成/链不上 ⇒ 逐枚同态才算齐。
    let value: &[(&str, &str)] = &[
        ("ZD1", "int main(void){ signed char c = 0; return _Generic(c, char: 1, signed char: 2, default: 3); }"),
        ("ZD2", "int main(void){ unsigned char c = 0; return _Generic(c, char: 1, unsigned char: 2, default: 3); }"),
        ("ZD3", "int main(void){ char c = 0; return _Generic(c, signed char: 1, char: 2, default: 3); }"),
        ("ZD4", "int main(void){ char c = 0; return _Generic(c, char: 0, signed char: 1, default: 2); }"),
        ("ZD5", "char __attribute__((mode(QI))) v; int main(void){ return sizeof v != 1; }"),
        ("ZD6", "signed char __attribute__((mode(HI))) v; int main(void){ return sizeof v != 2; }"),
        ("ZD7", "struct S { char b : 1; signed char c : 2; }; int main(void){ struct S s; s.c = -1; return s.c != -1; }"),
        ("ZD8", "enum E : char { A = -1 }; int main(void){ return (int)A != -1; }"),
        ("ZD9", "char s[] = \"ab\"; int main(void){ return s[0] != 'a'; }"),
        ("ZD10", "char c = 200; int main(void){ return (c < 0) ? 0 : 1; }"),
        ("ZD11", "int main(void){ unsigned u = (unsigned)(char)(-1); return u == 0xffffffffu ? 0 : 1; }"),
        ("ZD12", "int f(char c){ return c >> 8; } int main(void){ return f(-1) == -1 ? 0 : 1; }"),
        ("ZD13", "int g(signed char c){ return c >> 8; } int main(void){ return g(-1) == -1 ? 0 : 1; }"),
        ("ZD14", "int h(unsigned char c){ return c >> 8; } int main(void){ return h(255) == 0 ? 0 : 1; }"),
        ("ZD15", "char arr[4]; int main(void){ arr[0] = (char)-5; signed char *p = arr; return 0; }"),
        ("ZD16", "int main(void){ char c = -1; signed char d = -1; return (c == d) ? 0 : 1; }"),
        ("ZD17", "int main(void){ char c = 130; return c == -126 ? 0 : 1; }"),
        ("ZD18", "typedef char C; typedef signed char S; int main(void){ return sizeof(C) == sizeof(S) && sizeof(C) == 1 ? 0 : 1; }"),
        // 🟢 `D960` 站已收掉 `ZD19`/`ZD20`（那是 SCCP 折叠零扩展那一枚，与本枚同一道坎）⇒
        // 两形从「按设计红着的哨兵」搬进这一圈（乙面 24 形 ⇒ 26 形）。
        ("ZD19", "int main(void){ char c = -1; return (c / 2) == 0 ? 1 : 0; }"),
        ("ZD20", "int main(void){ char c = -1; return (c % 2) == -1 ? 0 : 1; }"),
        ("ZG1", "int main(void){ return __builtin_types_compatible_p(char, signed char); }"),
        ("ZG2", "int main(void){ return __builtin_types_compatible_p(char, char); }"),
        ("ZG3", "int main(void){ return __builtin_types_compatible_p(char, unsigned char); }"),
        ("ZG4", "int main(void){ return __builtin_types_compatible_p(signed char, signed char); }"),
        ("ZG5", "int main(void){ return _Generic((char){0}, char: 3, signed char: 4, default: 5); }"),
        ("ZG6", "int main(void){ return _Generic((signed char){0}, char: 3, signed char: 4, default: 5); }"),
    ];
    let build_run = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> Option<i32> {
        let csrc = dir.join(format!("dcc-d904b-{stem}.c"));
        fs::write(&csrc, format!("{src}\n")).expect("write source");
        let obj = dir.join(format!("dcc-d904b-{stem}.o"));
        let exe = dir.join(format!("dcc-d904b-{stem}.bin"));
        let c = Command::new(compiler)
            .args(extra)
            .args(["-c", "-o"])
            .arg(&obj)
            .arg(&csrc)
            .output()
            .expect("compile");
        let mut rc = None;
        if c.status.success() {
            let l = host_gcc_command()
                .arg("-w")
                .arg(&obj)
                .arg("-o")
                .arg(&exe)
                .output()
                .expect("link");
            if l.status.success() {
                let r = Command::new(&exe).output().expect("run");
                rc = Some(r.status.code().unwrap_or(-1));
            }
        }
        for pp in [&csrc, &obj, &exe] {
            fs::remove_file(pp).ok();
        }
        rc
    };
    for (tag, src) in value {
        for (mode, std) in [("gnu23", "-std=gnu23"), ("gnu89", "-std=gnu89")] {
            for opt in ["-O0", "-O2"] {
                let stem = format!("d904b-{tag}-{mode}-{opt}");
                let g = build_run("gcc", &[std, opt, "-w"], src, &stem);
                let d = build_run(dcc, &[std, opt], src, &stem);
                assert_eq!(g, d, "d904 乙 {tag} {mode} {opt}: 退出码不齐（静默错值）\n src: {src}\n gcc: {g:?}\n dcc: {d:?}");
            }
        }
    }
    // 🟢 `D960` 站收掉了这两枚哨兵 ⇒ `ZD19`/`ZD20` 已搬进上面 `value` 那一圈（那里现在含它们）。
}

#[expect(dead_code)]
fn d960_the_sccp_fold_keeps_signed_operands_signed_at_o2() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d960");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let build_run = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> Option<i32> {
        let sp = tmp.join(format!("{stem}.c"));
        fs::write(&sp, src).unwrap();
        let obj = tmp.join(format!("{stem}.o"));
        let exe = tmp.join(format!("{stem}.bin"));
        let c = if compiler == "gcc" {
            host_gcc_command()
                .args(extra)
                .arg("-c")
                .arg("-o")
                .arg(&obj)
                .arg(&sp)
                .output()
        } else {
            Command::new(dcc)
                .env("DCC_NO_PARALLEL", "1")
                .args(extra)
                .arg("-c")
                .arg("-o")
                .arg(&obj)
                .arg(&sp)
                .output()
        };
        let c = match c {
            Ok(r) => r,
            Err(_) => return None,
        };
        if !c.status.success() {
            return None;
        }
        let lk = host_gcc_command()
            .arg("-w")
            .arg(&obj)
            .arg("-o")
            .arg(&exe)
            .output()
            .ok()?;
        if !lk.status.success() {
            return None;
        }
        Some(
            Command::new(&exe)
                .output()
                .ok()?
                .status
                .code()
                .unwrap_or(-98),
        )
    };

    let cases: &[(&str, &str)] = &[
        ("ZE1", "int main(void){ char c = -1; return (c / 2) == 0 ? 1 : 0; }"),
        ("ZE2", "int main(void){ signed char c = -1; return (c / 2) == 0 ? 1 : 0; }"),
        ("ZE3", "int main(void){ short c = -1; return (c / 2) == 0 ? 1 : 0; }"),
        ("ZE4", "int main(void){ int c = -1; return (c / 2) == 0 ? 1 : 0; }"),
        ("ZE5", "int main(void){ long c = -1; return (c / 2) == 0 ? 1 : 0; }"),
        ("ZE6", "int main(void){ unsigned char c = 255; return (c / 2) == 127 ? 0 : 1; }"),
        ("ZE7", "int main(void){ char c = -7; return (c / 2) == -3 ? 1 : 0; }"),
        ("ZE8", "int main(void){ int c = -7; return (c / 2) == -3 ? 1 : 0; }"),
        ("ZE9", "int main(void){ char c = -7; return (c % 2) == -1 ? 0 : 1; }"),
        ("ZE10", "int main(void){ int c = -7; return (c % 2) == -1 ? 0 : 1; }"),
        ("ZE11", "int main(void){ char c = -1; return (c / 3) == 0 ? 1 : 0; }"),
        ("ZE12", "int main(void){ int c = -1; return (c / 3) == 0 ? 1 : 0; }"),
        ("ZE13", "int f(char c){ return c / 2; } int main(void){ return f(-7) == -3 ? 1 : 0; }"),
        ("ZE14", "int g(int c){ return c / 2; } int main(void){ return g(-7) == -3 ? 1 : 0; }"),
        ("ZE15", "int h(char c){ return c % 2; } int main(void){ return h(-7) == -1 ? 0 : 1; }"),
        ("ZI1", "int main(void){ int c=-1; return (c/2)==-1 ? 1 : 0; }"),
        ("ZI2", "int main(void){ int c=-1; return (c/2)==2147483647 ? 1 : 0; }"),
        ("ZI3", "int main(void){ int c=-1; return (c/2)==0 ? 1 : 0; }"),
        ("ZI4", "int main(void){ int c=-7; return (c/2)==-3 ? 1 : 0; }"),
        ("ZI5", "int main(void){ int c=-7; return (c%2)==-1 ? 1 : 0; }"),
        ("ZI6", "int main(void){ int c=-8; return (c>>2)==-2 ? 1 : 0; }"),
        ("ZI7", "int main(void){ int c=-1; return (c%2)==1 ? 1 : 0; }"),
        ("ZI8", "int main(void){ int c=-3; return (c/2)==-1 ? 1 : 0; }"),
        ("ZI9", "int main(void){ char c=-1; return (c/2)==-1 ? 1 : 0; }"),
        ("ZI10", "int main(void){ char c=-1; return (c/2)==0 ? 1 : 0; }"),
        ("ZI11", "int main(void){ int c=6; return (c/4)==1 ? 1 : 0; }"),
        ("ZI12", "int main(void){ int c=-1; return (c/1)==-1 ? 1 : 0; }"),
        ("ZH1", "int main(void){ char c = 200; return c > 100 ? 0 : 1; }"),
        ("ZH2", "int main(void){ char c = -1; unsigned u = c; return u == 0xffffffffu ? 0 : 1; }"),
        ("ZH3", "int main(void){ char buf[3] = {-1, 2, 3}; return buf[0] < 0 ? 0 : 1; }"),
        ("ZH4", "int main(void){ char c = -1; switch (c) { case -1: return 0; default: return 1; } }"),
        ("ZH5", "int main(void){ char c = -8; return (c >> 2) == -2 ? 0 : 1; }"),
        ("ZH6", "int main(void){ char c = -7; return (c / 2) == -3 ? 1 : 0; }"),
        ("ZH7", "int main(void){ char c = -7; return (c % 2) == -1 ? 0 : 1; }"),
        ("ZH8", "int main(void){ char c = -1; int i = c; long L = c; return (i == -1 && L == -1) ? 0 : 1; }"),
        ("ZH9", "char g(void){ return -1; } int main(void){ return g() < 0 ? 0 : 1; }"),
        ("ZH10", "struct S { char a; char b; } s = {-1, 1}; int main(void){ return (s.a > s.b) ? 1 : 0; }"),
        ("ZH11", "int main(void){ char c = -1; return (c * 2) == -2 ? 0 : 1; }"),
        ("ZH12", "int main(void){ char c = -1; return (c | 1) == -1 ? 0 : 1; }"),
        ("ZH13", "int main(void){ char c = 200; char d = c / 2; return d == -28 ? 0 : 1; }"),
        ("ZH15", "int f(char c){ return c < 0; } int main(void){ return f(-1) == 1 ? 0 : 1; }"),
        ("ZH16", "int main(void){ char c = -1; return ((c + 256) % 256) == 255 ? 0 : 1; }"),
        ("ZH17", "int main(void){ char arr[4] = {-1, -2, 3, 4}; int t = 0; for (int i = 0; i < 4; i++) t += arr[i]; return t == 2 ? 0 : 1; }"),
        ("ZH18", "int main(void){ char c = -1; return (c == (signed char)-1) ? 0 : 1; }"),
        ("ZH14", "int main(void){ char c = -1; unsigned long u = (unsigned long)(char)c; return u > 1000UL ? 1 : 0; }"),    ];
    let std = "-std=gnu23";
    for (tag, src) in cases {
        for opt in ["-O0", "-O2"] {
            let stem = format!("d960-{tag}-{opt}");
            let g = build_run("gcc", &[std, opt, "-w"], src, &stem);
            let d = build_run(dcc, &[std, opt], src, &stem);
            assert_eq!(
                g, d,
                "d960 {tag} {opt}: 退出码不齐（静默错值）\n src: {src}\n gcc: {g:?}\n dcc: {d:?}"
            );
        }
    }
}

#[expect(dead_code)]
fn d965_the_stddef_typedef_names_are_not_handed_out_by_the_compiler() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let srcs: &[(&str, &str)] = &[
        ("ZJ1", "nullptr_t p;"),
        ("ZJ2", "nullptr_t f(void);"),
        ("ZJ3", "int main(void){ nullptr_t p = 0; return 0; }"),
        ("ZJ4", "void g(nullptr_t);"),
        ("ZJ5", "typedef nullptr_t N;"),
        ("ZJ6", "struct S { nullptr_t p; };"),
        ("ZJ7", "int main(void){ return (int)sizeof(nullptr_t) == 8; }"),
        ("ZJ8", "size_t p;"),
        ("ZJ9", "wchar_t c;"),
        (
            "ZJ10",
            "typedef unsigned long size_t; size_t p; int main(void){ return sizeof p != 8; }",
        ),
        (
            "ZJ11",
            "typedef struct S { int a; } T; T v; int main(void){ return sizeof v != 4; }",
        ),
        ("ZJ12", "int main(void){ void *p = 0; return p == 0; }"),
        ("ZJ13", "__SIZE_TYPE__ p;"),
        ("ZJ14", "nullptr p; int main(void){ return p == 0; }"),
    ];
    let exact: &[&str] = &["ZJ4", "ZJ7", "ZJ10", "ZJ11", "ZJ12", "ZJ13"];
    let parity: &[&str] = &["ZJ1", "ZJ2", "ZJ3", "ZJ5", "ZJ6", "ZJ8", "ZJ9", "ZJ14"];
    assert_eq!(
        exact.len() + parity.len(),
        srcs.len(),
        "D965：十四形一枚不许掉（`ZJ4` 两档都归 exact —— 🟢 `D954` 站收掉 `gnu89` 那一档的过拒）"
    );
    for (tag, src) in srcs {
        for (mode, flags) in [("gnu23", vec!["-std=gnu23"]), ("gnu89", vec!["-std=gnu89"])] {
            let csrc = dir.join(format!("dcc-d958-{tag}-{mode}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d958-{tag}-{mode}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .args(&flags)
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d965-{tag}-{mode}"), src, &flags);
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            // 🟢 `D954` 站已收掉 `ZJ4` 在 `gnu89` 那一档的过拒（同一座 `d842_emit_param_names`、
            // 同一枚 `opts.c89_mode` 档旗）⇒ 那一枚哨兵按「哨兵只搬组、不改期望」搬进 `exact`：
            // 实测两档整串逐枚同（宿主 warning + `rc=0` 落产物，本站同）。
            let strict = exact.contains(tag);
            if !strict {
                assert!(parity.contains(tag), "D958：{tag} 不在任何一组");
            }
            assert_eq!(
                g.status.success(),
                out.status.success(),
                "d965 {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            assert_eq!(
                gobj.exists(),
                dobj.exists(),
                "d965 {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            if strict {
                let mut gv = d838_gcc_diags(&gs);
                let mut dv = d838_dcc_diags(&ds);
                gv.sort();
                dv.sort();
                assert_eq!(
                    gv, dv,
                    "d958 exact {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
                );
            }
            for pp in [&csrc, &gobj].iter() {
                fs::remove_file(pp).ok();
            }
        }
    }
    // 反面那一侧的**头文件**面（一行装不下，故不走上面的表）：`#include <stddef.h>` 之后 `size_t` 必须仍算类型。
    let hdr = "#include <stddef.h>\nint main(void){ return sizeof(size_t) != 8; }\n";
    let csrc = dir.join(format!("dcc-d958-hdr-{pid}.c"));
    fs::write(&csrc, hdr).expect("write header source");
    let gobj = dir.join(format!("dcc-d958-hdr-{pid}.gcc.o"));
    let g = host_gcc_command()
        .args(["-std=gnu23", "-w", "-c", "-o"])
        .arg(&gobj)
        .arg(&csrc)
        .output()
        .expect("gcc -c");
    let hdr_flags: Vec<&str> = vec!["-std=gnu23"];
    let (out, dobj) = run_object_test_flags("d965-hdr", hdr, &hdr_flags);
    assert_eq!(
        (g.status.success(), gobj.exists()),
        (true, true),
        "反面本：宿主该收 `#include <stddef.h>` 后的 `size_t`"
    );
    assert_eq!(
        (out.status.success(), dobj.exists()),
        (true, true),
        "反面本：本站摘掉内置名册之后仍要从头文件里认出 `size_t`（不许过拒真程序）\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for pp in [&csrc, &gobj].iter() {
        fs::remove_file(pp).ok();
    }
}

#[expect(dead_code)]
fn d954_the_kr_identifier_list_is_legal_before_c99_both_rulers() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("ZK1", r#"int f(x) { return 0; }"#),
        ("ZK2", r#"int g(bool) { return 0; }"#),
        ("ZK3", r#"const int h(zz) { return 0; }"#),
        ("ZK4", r#"int k(a, b) { return 0; }"#),
        ("ZK5", r#"int m(x) int x; { return x; }"#),
        ("ZL2", r#"int f(x, y) int y; { return y; }"#),
        ("ZL4", r#"int f(x) { return x + 1; }"#),
        ("ZL5", r#"int f(void) { return 0; } int g(a) { return a; }"#),
        ("ZL6", r#"typedef int I; I f(a) { return a; }"#),
        ("ZN1", r#"void (*g)(a);"#),
        ("ZN2", r#"int f(a);"#),
        ("ZN3", r#"void g(a, b);"#),
        ("ZN4", r#"typedef int I; I f(a);"#),
        ("ZN5", r#"static int f(a);"#),
        ("ZN6", r#"int f(void); int g(a) { return a; }"#),
        ("ZN7", r#"int f(a, b) ; void h(void) { }"#),
    ];
    assert_eq!(exact.len(), 16, "D954 甲面：十六形一枚不许掉");
    for (tag, src) in exact {
        for (mode, flags) in [
            ("gnu89", vec!["-std=gnu89"]),
            ("c17", vec!["-std=c17"]),
            ("gnu23", vec!["-std=gnu23"]),
        ] {
            let csrc = dir.join(format!("dcc-d954-{tag}-{mode}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d954-{tag}-{mode}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .args(&flags)
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d954-{tag}-{mode}"), src, &flags);
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            assert_eq!(
                g.status.success(),
                out.status.success(),
                "d954 {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            assert_eq!(
                gobj.exists(),
                dobj.exists(),
                "d954 {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            let mut gv = d838_gcc_diags(&gs);
            let mut dv = d838_dcc_diags(&ds);
            gv.retain(|(k, _, _, _)| k != "note");
            dv.retain(|(k, _, _, _)| k != "note");
            assert_eq!(
                gv, dv,
                "d954 {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            for pp in [&csrc, &gobj, &dobj] {
                fs::remove_file(pp).ok();
            }
        }
    }

    // 乙面：取值尺 —— 无名形参的槽位、类型表里写明的形参、跨寄存器那一圈，逐枚退出码必须两侧同。
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let build_run = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> Option<i32> {
        let sp = dir.join(format!("{stem}.c"));
        fs::write(&sp, src).unwrap();
        let obj = dir.join(format!("{stem}.o"));
        let exe = dir.join(format!("{stem}.bin"));
        let c = if compiler == "gcc" {
            host_gcc_command()
                .args(extra)
                .arg("-c")
                .arg("-o")
                .arg(&obj)
                .arg(&sp)
                .output()
        } else {
            Command::new(dcc)
                .env("DCC_NO_PARALLEL", "1")
                .args(extra)
                .arg("-c")
                .arg("-o")
                .arg(&obj)
                .arg(&sp)
                .output()
        };
        let c = match c {
            Ok(r) => r,
            Err(_) => return None,
        };
        if !c.status.success() {
            return None;
        }
        let lk = host_gcc_command()
            .arg("-w")
            .arg(&obj)
            .arg("-o")
            .arg(&exe)
            .output()
            .ok()?;
        if !lk.status.success() {
            return None;
        }
        Some(
            Command::new(&exe)
                .output()
                .ok()?
                .status
                .code()
                .unwrap_or(-98),
        )
    };
    let value: &[(&str, &str, i32)] = &[
        ("ZM1", r#"int f(x) { return x; } int main(void) { return f(3); }"#, 3),
        ("ZM2", r#"int f(a, b) { return a + b; } int main(void) { return f(2, 5); }"#, 7),
        ("ZM3", r#"int f(x) int x; { return x; } int main(void) { return f(4); }"#, 4),
        (
            "ZM4",
            r#"int f(a, b) int b; { return a + b; } int main(void) { return f(6, 1); }"#,
            7,
        ),
        (
            "ZM5",
            r#"int f(a, b); int f(a, b) { return a * b; } int main(void) { return f(2, 3); }"#,
            6,
        ),
        (
            "ZM6",
            r#"int f(x, y, z) { return y; } int main(void) { return f(1, 9, 3); }"#,
            9,
        ),
        ("ZM7", r#"int f(c) char c; { return c; } int main(void) { return f(9); }"#, 9),
        ("ZM8", r#"int f(x) { return x; } int main(void) { return f(200); }"#, 200),
        (
            "ZM9",
            r#"int f(a, b, c, d, e) { return c + d; } int main(void) { return f(0, 0, 2, 3, 0); }"#,
            5,
        ),
    ];
    assert_eq!(value.len(), 9, "D954 乙面：取值九形一枚不许掉");
    for (tag, src, want) in value {
        for opt in ["-O0", "-O2"] {
            let stem = format!("dcc-d954v-{tag}-{opt}-{pid}");
            let g = build_run("gcc", &["-std=gnu89", opt, "-w"], src, &stem);
            let d = build_run(dcc, &["-std=gnu89", opt], src, &stem);
            assert_eq!(
                g,
                Some(*want),
                "d954 取值 {tag} {opt}: 宿主读数变了（期望 {want}，现量 {g:?}）"
            );
            assert_eq!(
                d,
                Some(*want),
                "d954 取值 {tag} {opt}: 静默错值（gcc={g:?} dcc={d:?}）\n src: {src}"
            );
            for pp in [
                dir.join(format!("{stem}.c")),
                dir.join(format!("{stem}.o")),
                dir.join(format!("{stem}.bin")),
            ] {
                fs::remove_file(&pp).ok();
            }
        }
    }

    // 另户两枚哨兵（本枚不认领）：修好时这里红着提醒搬组。
    let nails: &[(&str, &str)] = &[
        ("ZL3", "int f(const x) { return 0; }"),
        ("ZN8", "void g(x, y) int x;"),
    ];
    for (tag, src) in nails {
        for (mode, flags) in [("gnu89", vec!["-std=gnu89"]), ("c17", vec!["-std=c17"])] {
            let csrc = dir.join(format!("dcc-d954nail-{tag}-{mode}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d954nail-{tag}-{mode}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .args(&flags)
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let (out, dobj) = run_object_test_flags(&format!("d954nail-{tag}-{mode}"), src, &flags);
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            let mine = (out.status.success(), dobj.exists());
            if *tag == "ZL3" {
                // 🔴 `D966` 站已收掉 `ZL3` 的**句子**那一半（只剩限定符 ⇒ 走 🟢 `D721` 那一臂）⇒ `c17` 那一档
                // 两侧整串逐枚同 ⇒ 按「哨兵只搬组、不改期望」在这一档改比整串；
                // 剩下的 pre-C99 档位线归 🔴 `D968`（本枚不认领）：宿主 `rc=0` **落产物** ⇒ 本站仍过拒。
                // 🟢 `D968` 站已收掉 `ZL3` 的 pre-C99 那一半 ⇒ 两档一律改**整串比**（哨兵只搬组、不改期望）：
                // `gnu89` 两侧零句、`rc=0` 落产物；`c17` 两侧同问 🟢 `D721` 那句、都不落产物。
                let want = if mode == "gnu89" { (true, true) } else { (false, false) };
                assert_eq!(
                    (g.status.success(), gobj.exists()),
                    want,
                    "D968 的宿主侧变了：ZL3 [{mode}] gcc 本应 {want:?}"
                );
                assert_eq!(
                    mine, want,
                    "D968 的本站侧变了：ZL3 [{mode}] 本站 = {mine:?} 本应 {want:?}"
                );
                let mut gv = d838_gcc_diags(&gs);
                let mut dv = d838_dcc_diags(&ds);
                gv.sort();
                dv.sort();
                assert_eq!(
                    gv, dv,
                    "🟢 `D968` 已收 ⇒ ZL3 [{mode}] 两侧整串必须逐枚同\n gcc: {gs}\n dcc: {ds}"
                );
            } else {
                assert_eq!(
                    mine,
                    (false, false),
                    "⚪ `D967` 的产物面变了：ZN8 [{mode}] 本站 = {mine:?}（两侧都该拒，只差句子）"
                );
            }
            for pp in [&csrc, &gobj, &dobj] {
                fs::remove_file(pp).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d966_the_qualifier_only_declarator_is_an_implicit_int_param_and_object() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let exact: &[(&str, &str)] = &[
        ("ZO1", r#"int f(const x) { return 0; }"#),
        ("ZO2", r#"int f(volatile y) { return 0; }"#),
        ("ZO5", r#"void g(const a);"#),
        ("ZO6", r#"int f(unsigned x) { return 0; }"#),
        ("ZO7", r#"int f(signed s) { return 0; }"#),
        ("ZO11", r#"int f(const x) { return x; }"#),
        ("ZO12", r#"int f(int x) { return x; }"#),
        ("ZP1", r#"const c;"#),
        ("ZP3", r#"static s;"#),
        ("ZP4", r#"volatile w;"#),
        ("ZP5", r#"signed v;"#),
        ("ZP6", r#"int f(const x);"#),
        ("ZP8", r#"int g(unsigned p) { return 0; }"#),
        ("ZP9", r#"const int k;"#),
        ("ZP10", r#"int h(void){ const auto_local = 1; return 0; }"#),
    ];
    let sentinels: &[(&str, &str, &str)] = &[
        (
            "ZO3",
            r#"int f(const x, y) { return 0; }"#,
            "⚪ 另户：名字表里第二枚 Ident 的伴句（宿主 `unknown type name ‘y’`）",
        ),
        (
            "ZO4",
            r#"int f(const x) int x; { return x; }"#,
            "⚪ 另户：`old-style parameter declarations in prototyped function definition`",
        ),
        (
            "ZO8",
            r#"int f(static st) { return 0; }"#,
            "⚪ 另户：存储类伴句的先后（宿主 implicit-int 在前）",
        ),
        (
            "ZO9",
            r#"int f(restrict r) { return 0; }"#,
            "旧户 ⚪ `D944`：`invalid use of ‘restrict’` 那座全站没有",
        ),
        (
            "ZO10",
            r#"int f(_Atomic at) { return 0; }"#,
            "🔴 `D966` 的残面：`_Atomic` 那一枚限定符没进 `spec_quals` 的账 ⇒ 仍走错臂",
        ),
    ];
    assert_eq!(exact.len(), 15, "D966：正面加反面 15 形一枚不许掉");
    for (tag, src) in exact {
        for (mode, flags) in [("c17", vec!["-std=c17"]), ("gnu23", vec!["-std=gnu23"])] {
            let csrc = dir.join(format!("dcc-d966-{tag}-{mode}-{pid}.c"));
            fs::write(&csrc, format!("{src}\n")).expect("write source");
            let gobj = dir.join(format!("dcc-d966-{tag}-{mode}-{pid}.gcc.o"));
            let g = host_gcc_command()
                .args(&flags)
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let (out, dobj) = run_object_test_flags(&format!("d966-{tag}-{mode}"), src, &flags);
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            assert_eq!(
                g.status.success(),
                out.status.success(),
                "d966 {tag} {mode}: rc 档不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            assert_eq!(
                gobj.exists(),
                dobj.exists(),
                "d966 {tag} {mode}: 产物在不在不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            let gv = d838_gcc_diags(&gs);
            let dv = d838_dcc_diags(&ds);
            assert_eq!(
                gv, dv,
                "d966 {tag} {mode}: 两侧整串不同\n src: {src}\n gcc: {gs}\n dcc: {ds}"
            );
            for pp in [&csrc, &gobj, &dobj] {
                fs::remove_file(pp).ok();
            }
        }
    }

    // 另户五形 + 本枚残面一枚：按当前读法钉（宿主与本枚的 `rc`/产物同 ⇒ 只差句子 ⇒ 不动档位那一格）。
    for (tag, src, note) in sentinels {
        let csrc = dir.join(format!("dcc-d966nail-{tag}-{pid}.c"));
        fs::write(&csrc, format!("{src}\n")).expect("write source");
        let gobj = dir.join(format!("dcc-d966nail-{tag}-{pid}.gcc.o"));
        let g = host_gcc_command()
            .args(["-std=c17", "-c", "-o"])
            .arg(&gobj)
            .arg(&csrc)
            .output()
            .expect("gcc -c");
        let (out, dobj) = run_object_test_flags(&format!("d966nail-{tag}"), src, &["-std=c17"]);
        let mine = (out.status.success(), dobj.exists());
        assert_eq!(mine, (false, false), "D966 残面 {tag}（{note}）产物面变了：{mine:?}");
        assert_eq!(
            (g.status.success(), gobj.exists()),
            (false, false),
            "D966 残面 {tag}：宿主侧本应拒"
        );
        for pp in [&csrc, &gobj, &dobj] {
            fs::remove_file(pp).ok();
        }
    }

    // 🟢 `D968` 站已收掉 pre-C99 那一半 ⇒ 这八形从「按设计红着的哨兵」**搬进整串比**那一圈：
    // 两侧都 `rc=0` 落产物（宿主零句 ⇒ 本站也必须零句；`data definition …` 那句 ⚪ `D839` 在这八形上一枚都不出现，
    // 因为它们都带限定符或存储类 ⇒ 整串可比）。修前读法见 `probe_green_zo.json`/`probe_green_zp.json` 的 `gnu89` 轮。
    let pre_c99_silent: &[(&str, &str)] = &[
        ("ZO1", r#"int f(const x) { return 0; }"#),
        ("ZO2", r#"int f(volatile y) { return 0; }"#),
        ("ZO5", r#"void g(const a);"#),
        ("ZO11", r#"int f(const x) { return x; }"#),
        ("ZP1", r#"const c;"#),
        ("ZP3", r#"static s;"#),
        ("ZP4", r#"volatile w;"#),
        ("ZP10", r#"int h(void){ const auto_local = 1; return 0; }"#),
    ];
    for (tag, src) in pre_c99_silent {
        let csrc = dir.join(format!("dcc-d966-89-{tag}-{pid}.c"));
        fs::write(&csrc, format!("{src}\n")).expect("write source");
        let gobj = dir.join(format!("dcc-d966-89-{tag}-{pid}.gcc.o"));
        let g = host_gcc_command()
            .args(["-std=gnu89", "-c", "-o"])
            .arg(&gobj)
            .arg(&csrc)
            .output()
            .expect("gcc -c");
        let (out, dobj) = run_object_test_flags(&format!("d966-89-{tag}"), src, &["-std=gnu89"]);
        let gs = String::from_utf8_lossy(&g.stderr).to_string();
        let ds = String::from_utf8_lossy(&out.stderr).to_string();
        assert_eq!(
            (g.status.success(), gobj.exists()),
            (true, true),
            "D968 的宿主侧变了：{tag} [gnu89] 本应零句、rc=0 落产物"
        );
        assert_eq!(
            (out.status.success(), dobj.exists()),
            (true, true),
            "🟢 `D968` 已收 ⇒ {tag} [gnu89] 本站应 `rc=0` 落产物（pre-C99 一句不问）\n{ds}"
        );
        let mut gv = d838_gcc_diags(&gs);
        let mut dv = d838_dcc_diags(&ds);
        gv.sort();
        dv.sort();
        assert_eq!(
            gv, dv,
            "🟢 `D968` 已收 ⇒ {tag} [gnu89] 两侧整串必须逐枚同\n gcc: {gs}\n dcc: {ds}"
        );
        for pp in [&csrc, &gobj, &dobj] {
            fs::remove_file(pp).ok();
        }
    }
}

#[expect(dead_code)]
fn d968_the_implicit_int_question_is_not_asked_before_c99() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d968");
    fs::create_dir_all(&dir).ok();
    let pid = std::process::id();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    // (tag, src, 档位, 附加旗)
    let cases: &[(&str, &str, &[&str], &[&str])] = &[
        ("ZQ1", "x;", &["gnu89", "c89", "gnu99", "c17", "gnu23"], &[]),
        (
            "ZQ10",
            "int h(void){ extern ex; return ex; }",
            &["gnu89", "c89", "gnu99", "c17", "gnu23"],
            &[],
        ),
        ("ZQ11", "double dl;", &["gnu89", "c89", "gnu99", "c17", "gnu23"], &[]),
        (
            "ZQ12",
            "int f(const x) { return 0; }",
            &["gnu89", "c89", "gnu99", "c17", "gnu23"],
            &[],
        ),
        ("ZQ13", "void g(const a);", &["gnu89", "c89", "gnu99", "c17", "gnu23"], &[]),
        (
            "ZQ14",
            "int f(char ch) { return 0; }",
            &["gnu89", "c89", "gnu99", "c17", "gnu23"],
            &[],
        ),
        ("ZQ15", "int q[1];", &["gnu89", "c89", "gnu99", "c17", "gnu23"], &[]),
        ("ZQ16", "struct S { int a; };", &["gnu89", "c89", "gnu99", "c17", "gnu23"], &[]),
        (
            "ZQ17",
            "union U { int a; }; char uc;",
            &["gnu89", "c89", "gnu99", "c17", "gnu23"],
            &[],
        ),
        (
            "ZQ18",
            "long ln; unsigned short usn; signed char scn;",
            &["gnu89", "c89", "gnu99", "c17", "gnu23"],
            &[],
        ),
        ("ZQ2", "const c;", &["gnu89", "c89", "gnu99", "c17", "gnu23"], &[]),
        ("ZQ3", "extern e;", &["gnu89", "c89", "gnu99", "c17", "gnu23"], &[]),
        ("ZQ4", "signed s;", &["gnu89", "c89", "gnu99", "c17", "gnu23"], &[]),
        ("ZQ5", "static st;", &["gnu89", "c89", "gnu99", "c17", "gnu23"], &[]),
        ("ZQ6", "register r;", &["gnu89", "c89", "gnu99", "c17", "gnu23"], &[]),
        ("ZQ7", "volatile w;", &["gnu89", "c89", "gnu99", "c17", "gnu23"], &[]),
        (
            "ZQ8",
            "int h(void){ const al = 1; return 0; }",
            &["gnu89", "c89", "gnu99", "c17", "gnu23"],
            &[],
        ),
        (
            "ZQ9",
            "int h(void){ bl = 1; return bl; }",
            &["gnu89", "c89", "gnu99", "c17", "gnu23"],
            &[],
        ),
        ("ZR1", "x;", &["gnu89", "c17", "gnu23"], &["-fpermissive"]),
        (
            "ZR10",
            "int h(void){ extern ex; return ex; }",
            &["gnu89", "c17", "gnu23"],
            &["-fpermissive"],
        ),
        ("ZR11", "double dl;", &["gnu89", "c17", "gnu23"], &["-fpermissive"]),
        (
            "ZR12",
            "int f(const x) { return 0; }",
            &["gnu89", "c17", "gnu23"],
            &["-fpermissive"],
        ),
        ("ZR13", "void g(const a);", &["gnu89", "c17", "gnu23"], &["-fpermissive"]),
        ("ZR2", "const c;", &["gnu89", "c17", "gnu23"], &["-fpermissive"]),
        ("ZR3", "extern e;", &["gnu89", "c17", "gnu23"], &["-fpermissive"]),
        ("ZR4", "signed s;", &["gnu89", "c17", "gnu23"], &["-fpermissive"]),
        ("ZR5", "static st;", &["gnu89", "c17", "gnu23"], &["-fpermissive"]),
        ("ZR6", "register r;", &["gnu89", "c17", "gnu23"], &["-fpermissive"]),
        ("ZR7", "volatile w;", &["gnu89", "c17", "gnu23"], &["-fpermissive"]),
        (
            "ZR8",
            "int h(void){ const al = 1; return 0; }",
            &["gnu89", "c17", "gnu23"],
            &["-fpermissive"],
        ),
    ];
    // 残面（⚪ `D968` 不认领的那一圈）：(tag, 档位, 本站整串)
    let residual: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
        ("ZQ1", "gnu89", &[]),
        ("ZQ1", "c89", &[]),
        (
            "ZQ1",
            "gnu99",
            &[("error", 1, 1, "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]")],
        ),
        ("ZQ1", "c17", &[("error", 1, 1, "unknown type or typedef 'x'")]),
        (
            "ZQ1",
            "gnu23",
            &[("error", 1, 1, "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]")],
        ),
        ("ZR1", "gnu89", &[]),
        (
            "ZR1",
            "c17",
            &[("warning", 1, 1, "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]")],
        ),
        (
            "ZR1",
            "gnu23",
            &[("warning", 1, 1, "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]")],
        ),
    ];
    for (tag, src, stds, extra) in cases {
        for std in *stds {
            let stdflag = format!("-std={}", std);
            let mut flags: Vec<&str> = vec![stdflag.as_str()];
            flags.extend_from_slice(extra);
            let stem = format!("dcc-d968-{}-{}-{}", tag, std.replace("-std=", ""), pid);
            let csrc = dir.join(stem.clone() + ".c");
            fs::write(&csrc, format!("{}\n", src)).expect("write source");
            let gobj = dir.join(stem.clone() + ".gcc.o");
            let dobj = dir.join(stem.clone() + ".dcc.o");
            let g = host_gcc_command()
                .args(&flags)
                .args(["-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc -c");
            let out = Command::new(dcc)
                .env("DCC_NO_PARALLEL", "1")
                .args(&flags)
                .args(["-c", "-o"])
                .arg(&dobj)
                .arg(&csrc)
                .output()
                .expect("run dcc");
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let ds = String::from_utf8_lossy(&out.stderr).to_string();
            let pair = (out.status.success(), dobj.exists());
            assert_eq!(
                pair,
                (g.status.success(), gobj.exists()),
                "D968 {} [{} {:?}]: rc/产物不齐\n src: {}\n gcc: {}\n dcc: {}",
                tag,
                std,
                extra,
                src,
                gs,
                ds
            );
            if residual.iter().any(|(t, m, _)| *t == *tag && *m == *std) {
                let want = residual
                    .iter()
                    .find(|(t, m, _)| *t == *tag && *m == *std)
                    .map(|(_, _, w)| w.to_vec())
                    .unwrap();
                let want: Vec<(String, u32, u32, String)> = want
                    .iter()
                    .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
                    .collect();
                let mut dv: Vec<(String, u32, u32, String)> = d838_dcc_diags(&ds)
                    .into_iter()
                    .map(|(k, m, l, c)| (k, l, c, m))
                    .collect();
                dv.sort();
                let mut wv = want;
                wv.sort();
                assert_eq!(
                    dv,
                    wv,
                    "⚪ `D839` 的哨兵按设计红：{} [{}] 本站整串变了（那句 `data definition …` 落了座 ⇒ 搬进上面整串比）\n{}",
                    tag,
                    std,
                    ds
                );
            } else {
                let mut gv: Vec<(String, u32, u32, String)> = d838_gcc_diags(&gs)
                    .into_iter()
                    .map(|(k, m, l, c)| (k, l, c, m))
                    .collect();
                let mut dv: Vec<(String, u32, u32, String)> = d838_dcc_diags(&ds)
                    .into_iter()
                    .map(|(k, m, l, c)| (k, l, c, m))
                    .collect();
                gv.sort();
                dv.sort();
                assert_eq!(
                    gv, dv,
                    "D968 {} [{} {:?}]: 整串不齐\n gcc: {}\n dcc: {}",
                    tag, std, extra, gs, ds
                );
            }
            for pp in [&csrc, &gobj, &dobj] {
                fs::remove_file(pp).ok();
            }
        }
    }
}

#[expect(dead_code)]
fn d963_a_substituted_constant_keeps_its_type_so_the_compare_stays_unsigned() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d963");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let std = "-std=gnu23";
    let build_run = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> Option<i32> {
        let sp = tmp.join(format!("{stem}.c"));
        fs::write(&sp, src).unwrap();
        let obj = tmp.join(format!("{stem}.o"));
        let exe = tmp.join(format!("{stem}.bin"));
        let c = if compiler == "gcc" {
            host_gcc_command()
                .args(extra)
                .arg("-c")
                .arg("-o")
                .arg(&obj)
                .arg(&sp)
                .output()
        } else {
            Command::new(dcc)
                .env("DCC_NO_PARALLEL", "1")
                .args(extra)
                .arg("-c")
                .arg("-o")
                .arg(&obj)
                .arg(&sp)
                .output()
        };
        let c = match c {
            Ok(r) => r,
            Err(_) => return None,
        };
        if !c.status.success() {
            return None;
        }
        let lk = host_gcc_command()
            .arg("-w")
            .arg(&obj)
            .arg("-o")
            .arg(&exe)
            .output()
            .ok()?;
        if !lk.status.success() {
            return None;
        }
        Some(
            Command::new(&exe)
                .output()
                .ok()?
                .status
                .code()
                .unwrap_or(-98),
        )
    };

    // 正面：两侧退出码逐枚同（两档都要），抄本 = 宿主现量
    let cases: &[(&str, &str)] = &[
        (
            "ZB1",
            r#"int main(void){ unsigned long u = (unsigned long)(char)-1; return u > 1000UL ? 1 : 0; }"#,
        ),
        (
            "ZB3",
            r#"int main(void){ unsigned long u = 0UL; return u - 1UL > 1000UL ? 1 : 0; }"#,
        ),
        (
            "ZB12",
            r#"int main(void){ unsigned long u = (unsigned long)(int)-1; return (u < 0UL) ? 1 : 0; }"#,
        ),
        (
            "ZB16",
            r#"int main(void){ signed char c = -1; unsigned long u = c; return u > 100UL ? 1 : 0; }"#,
        ),
        ("ZB2", r#"int main(void){ unsigned long u = 5UL; return u < 3UL ? 1 : 0; }"#),
        (
            "ZB4",
            r#"int main(void){ unsigned int u = 0u; return u - 1u > 1000u ? 1 : 0; }"#,
        ),
        ("ZB6", r#"int main(void){ long long s = -1; return s > 0 ? 1 : 0; }"#),
        ("ZB7", r#"int main(void){ unsigned char a = 200; return a > 100 ? 1 : 0; }"#),
        ("ZB8", r#"int main(void){ unsigned short a = 60000u; return a > 100 ? 1 : 0; }"#),
        (
            "ZB9",
            r#"int main(void){ unsigned long a = 7UL, b = 9UL; return (a >= b) ? 1 : 0; }"#,
        ),
        ("ZB10", r#"int main(void){ unsigned long a = 7UL; return (a <= 7UL) ? 1 : 0; }"#),
        ("ZB14", r#"int main(void){ unsigned long u = 2UL; return (u == 2UL) ? 1 : 0; }"#),
        ("ZB15", r#"int main(void){ unsigned long u = 2UL; return (u != 2UL) ? 1 : 0; }"#),
        // 以下三枚从前钉在 🔴 `D972` 的哨兵圈里（本站腿自己写的指令：修好即红 ⇒ 搬组）。
        // 🟢 `D972` 站（折叠比较取常见算术转换那一枚类型）收口后，逐档同读
        // （现量 `.work_tmp/st_d972/reg_forms_zb.json`：十六枚全 `V-SAME`）⇒ 搬进这一圈。
        (
            "ZB5",
            r#"int main(void){ unsigned long long u = 1ULL; long s = -1; return u > s ? 1 : 0; }"#,
        ),
        (
            "ZB11",
            r#"int main(void){ unsigned u = 4294967295u; return (u == -1) ? 1 : 0; }"#,
        ),
        (
            "ZB13",
            r#"int main(void){ int a = -1; unsigned b = 1u; return (a > b) ? 1 : 0; }"#,
        ),
    ];
    for (tag, src) in cases {
        for opt in ["-O0", "-O2"] {
            let g = build_run("gcc", &[std, opt, "-w"], src, &format!("d963-{tag}-{opt}"));
            let d = build_run(dcc, &[std, opt], src, &format!("d963-{tag}-{opt}"));
            assert_eq!(
                g, d,
                "d963 {tag} {opt}: 退出码不齐（静默错值）\n src: {src}\n gcc: {g:?}\n dcc: {d:?}"
            );
        }
    }

    // 🔴 `D972` 的哨兵三枚（`ZB5`/`ZB11`/`ZB13`）已在 🟢 `D972` 站收口时搬进上面那一圈
    // ⇒ 这一圈按设计留空（哨兵的去处是同读圈，不是改写期望）。
}

#[expect(dead_code)]
fn d972_a_folded_comparison_is_evaluated_in_the_common_arithmetic_type() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d972");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let std = "-std=gnu23";
    let build_run = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> Option<i32> {
        let sp = tmp.join(format!("{stem}.c"));
        fs::write(&sp, src).unwrap();
        let obj = tmp.join(format!("{stem}.o"));
        let exe = tmp.join(format!("{stem}.bin"));
        let c = if compiler == "gcc" {
            host_gcc_command()
                .args(extra)
                .arg("-c")
                .arg("-o")
                .arg(&obj)
                .arg(&sp)
                .output()
        } else {
            Command::new(dcc)
                .env("DCC_NO_PARALLEL", "1")
                .args(extra)
                .arg("-c")
                .arg("-o")
                .arg(&obj)
                .arg(&sp)
                .output()
        };
        let c = match c {
            Ok(r) => r,
            Err(_) => return None,
        };
        if !c.status.success() {
            return None;
        }
        let lk = host_gcc_command()
            .arg("-w")
            .arg(&obj)
            .arg("-o")
            .arg(&exe)
            .output()
            .ok()?;
        if !lk.status.success() {
            return None;
        }
        Command::new(&exe)
            .output()
            .ok()
            .map(|r| r.status.code().unwrap_or(-99))
    };

    // (形, 源文, -O0 宿主, -O2 宿主)
    let cases: [(&str, &str, i32, i32); 34] = [
        ("ZT1", "int main(void){ unsigned long long u = 1ULL; long s = -1; return u > s ? 1 : 0; }", 0, 0),
        ("ZT2", "int main(void){ unsigned u = 4294967295u; return (u == -1) ? 1 : 0; }", 1, 1),
        ("ZT3", "int main(void){ int a = -1; unsigned b = 1u; return (a > b) ? 1 : 0; }", 1, 1),
        ("ZT4", "int main(void){ unsigned long u = 0UL; long s = -1L; return (u < s) ? 1 : 0; }", 1, 1),
        ("ZT5", "int main(void){ unsigned long u = 5UL; long s = 5L; return (u >= s) ? 1 : 0; }", 1, 1),
        ("ZT6", "int main(void){ unsigned long long u = 0ULL; int s = -1; return (u != (unsigned long long)-1) ? 1 : 0; }", 1, 1),
        ("ZT7", "int main(void){ unsigned int u = 3u; signed char s = -4; return (u > s) ? 1 : 0; }", 0, 0),
        ("ZT8", "int main(void){ unsigned char a = 200; signed char b = -1; return (a > b) ? 1 : 0; }", 1, 1),
        ("ZT9", "int main(void){ short a = 200; signed char b = -1; return (a > b) ? 1 : 0; }", 1, 1),
        ("ZT10", "int main(void){ unsigned a = 2u; unsigned b = 3u; return (a > b) ? 1 : 0; }", 0, 0),
        ("ZT11", "int main(void){ int a = -2; int b = 3; return (a > b) ? 1 : 0; }", 0, 0),
        ("ZT12", "int main(void){ long a = -1L; unsigned long b = 0UL; return (a < b) ? 1 : 0; }", 0, 0),
        ("ZT13", "int main(void){ unsigned long u = 7UL; long s = 8L; return (u <= s) ? 1 : 0; }", 1, 1),
        ("ZT14", "int main(void){ unsigned long long u = 1ULL; long long s = -1LL; return (u == (unsigned long long)-1 ? 1 : 0) + (u < (unsigned long long)-1 ? 0 : 1); }", 0, 0),
        ("ZT15", "int main(void){ unsigned u = 1u; long long s = -1LL; return (u < s) ? 1 : 0; }", 0, 0),
        ("ZT16", "int main(void){ long long s = -1LL; unsigned u = 1u; return (s < u) ? 1 : 0; }", 1, 1),
        ("ZT17", "int main(void){ unsigned u = 0u; return (u - 1u > 1000u) ? 1 : 0; }", 1, 1),
        ("ZT18", "int main(void){ unsigned long u = 0UL; return (u - 1UL > 1000UL) ? 1 : 0; }", 1, 1),
        ("ZT19", "int main(void){ char c = -1; unsigned long u = (unsigned long)c; return (u > 1000UL) ? 1 : 0; }", 1, 1),
        ("ZT20", "int main(void){ int a = 3; unsigned b = 3u; return (a == b) ? 1 : 0; }", 1, 1),
        ("ZT21", "int main(void){ int arr[2]; int *p = arr; return (p > (int *)0) ? 1 : 0; }", 1, 1),
        ("ZT22", "int main(void){ unsigned u = 2u; return (u / 1u > 1u) ? 1 : 0; }", 1, 1),
        ("ZT23", "int main(void){ return (((__uint128_t)1 << 127) > (__uint128_t)1) ? 1 : 0; }", 1, 1),
        ("ZT24", "int main(void){ return (((__uint128_t)0 - 1) > 5) ? 1 : 0; }", 1, 1),
        ("ZT25", "int main(void){ return (3 > ((__uint128_t)0 - 1)) ? 1 : 0; }", 0, 0),
        ("ZT26", "int main(void){ return (((__int128)-1 < (__uint128_t)1)) ? 1 : 0; }", 0, 0),
        ("ZR1", "unsigned long f1(unsigned long u, long s){ return u > s ? 1 : 0; } int main(void){ return f1(1UL, -1L) ? 1 : 0; }", 0, 0),
        ("ZR2", "unsigned long f2(unsigned long u, long s){ return u < s ? 1 : 0; } int main(void){ return f2(0UL, -1L) ? 1 : 0; }", 1, 1),
        ("ZR3", "int f3(int a, unsigned b){ return a > b ? 1 : 0; } int main(void){ return f3(-1, 1u) ? 1 : 0; }", 1, 1),
        ("ZR4", "unsigned long long f4(unsigned long long u, long s){ return u >= (unsigned long long)s ? 1 : 0; } int main(void){ return f4(1ULL, -1L) ? 1 : 0; }", 0, 0),
        ("ZR5", "long f5(long a, unsigned b){ return a < (long)b ? 1 : 0; } int main(void){ return f5(-2L, 3u) ? 1 : 0; }", 1, 1),
        ("ZR6", "unsigned f6(unsigned u, int s){ return u == (unsigned)s ? 1 : 0; } int main(void){ return f6(4294967295u, -1) ? 1 : 0; }", 1, 1),
        ("ZR7", "int f7(int a, int b){ return a > b ? 1 : 0; } int main(void){ return f7(3, 1) ? 1 : 0; }", 1, 1),
        ("ZR8", "unsigned f8(unsigned a, unsigned b){ return a > b ? 1 : 0; } int main(void){ return f8(3u, 1u) ? 1 : 0; }", 1, 1),
    ];
    for (tag, src, g0, g2) in cases {
        for (opt, g) in [("-O0", g0), ("-O2", g2)] {
            let stem = format!("d972-{tag}-{opt}");
            let d = build_run(dcc, &[std, opt], src, &stem);
            let r = build_run("gcc", &[std, opt, "-w"], src, &stem);
            assert_eq!(r.unwrap_or(-99), g, "D972 {tag} {opt}: 宿主读法变了\n src: {src}");
            assert_eq!(
                d, r,
                "D972 {tag} {opt}: 退出码不齐（静默错值）\n src: {src}\n gcc: {r:?}\n dcc: {d:?}"
            );
        }
    }
}

#[expect(dead_code)]
fn d958_constexpr_semantics_are_asked_as_gcc_asks_them() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d958");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let std = "-std=gnu23";
    // (形, 源文, 宿主 rc, 宿主落产物?)
    let refuse: [(&str, &str, i32, bool); 13] = [
        ("AC4", r#"constexpr constexpr int x = 1;"#, 1, false),
        ("AC7", r#"constexpr int x;"#, 1, false),
        ("AC8", r#"constexpr typedef int CI;"#, 1, false),
        ("AC9", r#"struct S { constexpr int m; };"#, 1, false),
        ("AC27", r#"typedef constexpr int CI;"#, 1, false),
        ("AC28", r#"constexpr int arr[2];"#, 1, false),
        ("AC30", r#"constexpr int f(void);"#, 1, false),
        ("AC31", r#"constexpr int f(void) { return 1; }"#, 1, false),
        ("AC32", r#"int main(void){ constexpr int y; return 0; }"#, 1, false),
        ("AC33", r#"constexpr int x = 1, y;"#, 1, false),
        ("AC34", r#"constexpr extern int x = 1;"#, 1, false),
        ("ZM2", r#"struct S { constexpr int m; int n; };"#, 1, false),
        ("ZM3", r#"struct S { int a; constexpr int m; };"#, 1, false),
    ];
    let accept: [(&str, &str); 7] = [
        ("AC1", r#"constexpr int x = 1;"#),
        ("AC2", r#"int f(void){ constexpr int y = 2; return y; }"#),
        ("AC3", r#"constexpr int arr[2] = {1, 2};"#),
        ("AC5", r#"constexpr auto x = 1;"#),
        ("AC6", r#"constexpr static int x = 1;"#),
        ("AC29", r#"constexpr int x = 1; constexpr int y = 2;"#),
        ("AC35", r#"constexpr int arr[2] = {1,2}; int main(void){ return arr[1]; }"#),
    ];
    let build = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> (i32, bool) {
        let sp = tmp.join(format!("{stem}.c"));
        fs::write(&sp, src).unwrap();
        let obj = tmp.join(format!("{stem}.o"));
        fs::remove_file(&obj).ok();
        let r = if compiler == "gcc" {
            host_gcc_command()
                .args(extra)
                .arg("-c")
                .arg("-o")
                .arg(&obj)
                .arg(&sp)
                .output()
        } else {
            Command::new(dcc)
                .env("DCC_NO_PARALLEL", "1")
                .args(extra)
                .arg("-c")
                .arg("-o")
                .arg(&obj)
                .arg(&sp)
                .output()
        };
        let rc = r.map(|o| o.status.code().unwrap_or(-99)).unwrap_or(-99);
        (rc, obj.exists())
    };
    for (tag, src, grc, gobj) in refuse {
        let (drc, dobj) = build(dcc, &[std, "-w"], src, &format!("d958-r-{tag}"));
        let (g, o) = build("gcc", &[std, "-w"], src, &format!("d958-r-{tag}-g"));
        assert_eq!((g, o), (grc, gobj), "D958 {tag}: 宿主读法变了\n src: {src}");
        assert_eq!(
            (drc, dobj),
            (1, false),
            "D958 {tag}: 假收没收到（dcc rc={drc} 落产物={dobj}）⇒ 这一问没收口\n src: {src}"
        );
    }
    for (tag, src) in accept {
        let (drc, dobj) = build(dcc, &[std], src, &format!("d958-a-{tag}"));
        let (grc, gobj) = build("gcc", &[std, "-w"], src, &format!("d958-a-{tag}-g"));
        assert_eq!(
            (drc, dobj),
            (grc, gobj),
            "D958 反面锚 {tag}: 合法形被动了（gcc=({grc},{gobj}) dcc=({drc},{dobj})）\n src: {src}"
        );
    }
}

#[expect(dead_code)]
fn d975_a_member_constexpr_written_midway_is_refused_as_gcc_refuses_it() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d975");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let mid: [(&str, &str); 5] = [
        ("ZM1", r#"struct S { int constexpr m; };"#),
        ("ZM4", r#"struct S { unsigned constexpr int m; };"#),
        ("ZM5", r#"struct S { const constexpr int m; };"#),
        ("ZM7", r#"union U { int constexpr m; };"#),
        ("ZM9", r#"struct S { int constexpr m; int n; };"#),
    ];
    let sentinel: [(&str, &str); 2] = [
        ("ZM10", r#"struct S { constexpr static int m; };"#),
        ("ZM11", r#"struct S { static constexpr int m; };"#),
    ];
    let build = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> (i32, bool) {
        let sp = tmp.join(format!("{stem}.c"));
        fs::write(&sp, src).unwrap();
        let obj = tmp.join(format!("{stem}.o"));
        fs::remove_file(&obj).ok();
        let mut cmd = Command::new(if compiler == "gcc" { "gcc" } else { dcc });
        if compiler != "gcc" {
            cmd.env("DCC_NO_PARALLEL", "1");
        }
        let r = cmd
            .args(extra)
            .arg("-c")
            .arg("-o")
            .arg(&obj)
            .arg(&sp)
            .output();
        let rc = r.map(|o| o.status.code().unwrap_or(-99)).unwrap_or(-99);
        (rc, obj.exists())
    };
    for (tag, src) in mid {
        let (grc, gobj) = build("gcc", &["-std=gnu23", "-w"], src, &format!("d975-m-{tag}-g"));
        let (drc, dobj) = build(dcc, &["-std=gnu23", "-w"], src, &format!("d975-m-{tag}"));
        assert_eq!((grc, gobj), (1, false), "D975 {tag}: 宿主读法变了\n src: {src}");
        assert_eq!(
            (drc, dobj),
            (1, false),
            "D975 {tag}: 假收没收到（dcc rc={drc} 落产物={dobj}）⇒ 成员位串中那一格没收口\n src: {src}"
        );
    }
    for (tag, src) in sentinel {
        for std in ["-std=gnu23", "-std=gnu89"] {
            let (grc, gobj) = build("gcc", &[std, "-w"], src, &format!("d975-s-{tag}-g"));
            let (drc, dobj) = build(dcc, &[std, "-w"], src, &format!("d975-s-{tag}"));
            assert_eq!(
                (grc, gobj),
                (drc, dobj),
                "D975 哨兵 {tag} {std}: 本枚动了别枚已收的格子（gcc=({grc},{gobj}) dcc=({drc},{dobj})）\n src: {src}"
            );
        }
    }
    // gnu89 那一档：五枚中段的形状**曾经**是另一问（一枚声明符之后跟着第二枚名字/又一枚说明符）⇒
    // 该户 🔴 `D976` 站收口后，这里按新现量重钉成「两侧都 `rc=1` 不落产物」（搬家记录见 🟢 `D976` 那一行，
    // 尺面 `.work_tmp/st_d958/d976_post_gnu89.jsonl` + `d975_post_gnu89.jsonl`）。
    for (tag, src) in mid {
        let (grc, gobj) = build("gcc", &["-std=gnu89", "-w"], src, &format!("d975-8-{tag}-g"));
        let (drc, dobj) = build(dcc, &["-std=gnu89", "-w"], src, &format!("d975-8-{tag}"));
        assert_eq!(
            (grc, gobj),
            (1, false),
            "D975 {tag} gnu89: 宿主读法变了（这一面归 🔴 `D976`，本枚不碰）\n src: {src}"
        );
        assert_eq!(
            (drc, dobj),
            (1, false),
            "D975 {tag} gnu89: 那一面的哨兵搬家 —— 🔴 `D976` 站按新现量收口（修前本站 `rc=0` 落产物，实测见 `.work_tmp/st_d958/d976_post_gnu89.jsonl` 同尺），故这里改钉成「两侧都拒且不落产物」\n src: {src}"
        );
    }
}

#[expect(dead_code)]
fn d976_a_bare_name_after_a_member_declarator_is_refused_as_gcc_refuses_it() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d976");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let refuse: [(&str, &str); 8] = [
        ("ZN1", r#"struct S { int a b; };"#),
        ("ZN2", r#"struct S { int a b; int c; };"#),
        ("ZN3", r#"struct S { int a b, c; };"#),
        ("ZN4", r#"typedef int T; struct S { int a T; };"#),
        ("ZN9", r#"struct S { int const a b; };"#),
        ("ZN10", r#"struct S { int a; int b c; };"#),
        ("ZN11", r#"struct S { int a asm("x1"); };"#),
        ("ZN12", r#"struct S { int a __asm__("x2"); };"#),
    ];
    let accept: [(&str, &str); 4] = [
        ("ZN5", r#"struct S { int a; };"#),
        ("ZN6", r#"struct S { int a, b; };"#),
        ("ZN7", r#"struct S { int a : 3; int b; };"#),
        ("ZN8", r#"struct S { int a __attribute__((packed)); };"#),
    ];
    let build = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> (i32, bool) {
        let sp = tmp.join(format!("{stem}.c"));
        fs::write(&sp, src).unwrap();
        let obj = tmp.join(format!("{stem}.o"));
        fs::remove_file(&obj).ok();
        let mut cmd = Command::new(if compiler == "gcc" { "gcc" } else { dcc });
        if compiler != "gcc" {
            cmd.env("DCC_NO_PARALLEL", "1");
        }
        let r = cmd
            .args(extra)
            .arg("-c")
            .arg("-o")
            .arg(&obj)
            .arg(&sp)
            .output();
        let rc = r.map(|o| o.status.code().unwrap_or(-99)).unwrap_or(-99);
        (rc, obj.exists())
    };
    for (tag, src) in refuse {
        for std in ["-std=gnu23", "-std=gnu89"] {
            let (grc, gobj) = build("gcc", &[std, "-w"], src, &format!("d976-r-{tag}-{std}-g"));
            let (drc, dobj) = build(dcc, &[std, "-w"], src, &format!("d976-r-{tag}-{std}"));
            assert_eq!((grc, gobj), (1, false), "D976 {tag} {std}: 宿主读法变了\n src: {src}");
            assert_eq!(
                (drc, dobj),
                (1, false),
                "D976 {tag} {std}: 假收没收到（dcc rc={drc} 落产物={dobj}）⇒ 那一格没收口\n src: {src}"
            );
        }
    }
    for (tag, src) in accept {
        for std in ["-std=gnu23", "-std=gnu89"] {
            let (grc, gobj) = build("gcc", &[std, "-w"], src, &format!("d976-a-{tag}-{std}-g"));
            let (drc, dobj) = build(dcc, &[std], src, &format!("d976-a-{tag}-{std}"));
            assert_eq!(
                (drc, dobj),
                (grc, gobj),
                "D976 反面锚 {tag} {std}: 合法成员形被动了（gcc=({grc},{gobj}) dcc=({drc},{dobj})）\n src: {src}"
            );
        }
    }
}

#[expect(dead_code)]
fn d951_an_unknown_double_underscore_name_is_refused_as_gcc_refuses_it() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d951");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let refuse: [(&str, &str); 5] = [
        ("O1", r#"__forceinline_always_attributes __auto_type x = 1;"#),
        ("O4", r#"__nonexistent_kernel_macro x = 1;"#),
        ("O6", r#"__visible __auto_type x = 1;"#),
        ("O11", r#"unsigned __visible w = 1;"#),
        ("Q7", r#"int __forceinline fi = 1;"#),
    ];
    let anchor: [(&str, &str); 13] = [
        ("P1", r#"__attribute__((weak)) int wq(void) { return 1; }"#),
        ("P2", r#"typedef int __int; __int y = 2;"#),
        ("P4", r#"__extension__ int ee = 1;"#),
        ("P5", r#"int aa __asm__("my_asm_name") = 1;"#),
        ("P6", r#"__attribute__((aligned(8))) int al = 1;"#),
        ("P7", r#"int * __restrict__ rp;"#),
        ("P8", r#"__volatile__ int vv = 1;"#),
        ("P9", r#"__const__ int cc = 1;"#),
        ("P10", r#"int __seg_gs *sgs;"#),
        ("P11", r#"void __attribute__((noreturn)) nfn(void) { for (;;) {} }"#),
        ("P12", r#"__attribute__((weak)) __auto_type wa = 1;"#),
        ("P13", r#"int arr[1] __attribute__((aligned(8)));"#),
        ("O8", r#"__attribute__((aligned(8))) __auto_type x = 1;"#),
    ];
    let build = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> (i32, bool) {
        let sp = tmp.join(format!("{stem}.c"));
        fs::write(&sp, src).unwrap();
        let obj = tmp.join(format!("{stem}.o"));
        fs::remove_file(&obj).ok();
        let mut cmd = Command::new(if compiler == "gcc" { "gcc" } else { dcc });
        if compiler != "gcc" {
            cmd.env("DCC_NO_PARALLEL", "1");
        }
        let r = cmd
            .args(extra)
            .arg("-c")
            .arg("-o")
            .arg(&obj)
            .arg(&sp)
            .output();
        let rc = r.map(|o| o.status.code().unwrap_or(-99)).unwrap_or(-99);
        (rc, obj.exists())
    };
    for (tag, src) in refuse {
        for std in ["-std=gnu23", "-std=gnu89"] {
            let (grc, gobj) = build("gcc", &[std, "-w"], src, &format!("d951-r-{tag}-{std}-g"));
            let (drc, dobj) = build(dcc, &[std, "-w"], src, &format!("d951-r-{tag}-{std}"));
            assert_eq!((grc, gobj), (1, false), "D951 {tag} {std}: 宿主读法变了\n src: {src}");
            assert_eq!(
                (drc, dobj),
                (1, false),
                "D951 {tag} {std}: 假收没收到（dcc rc={drc} 落产物={dobj}）⇒ 那一圈没摘干净\n src: {src}"
            );
        }
    }
    for (tag, src) in anchor {
        for std in ["-std=gnu23", "-std=gnu89"] {
            let (grc, gobj) = build("gcc", &[std, "-w"], src, &format!("d951-a-{tag}-{std}-g"));
            let (drc, dobj) = build(dcc, &[std], src, &format!("d951-a-{tag}-{std}"));
            assert_eq!(
                (drc, dobj),
                (grc, gobj),
                "D951 反面锚 {tag} {std}: 合法内核拼写被动了（gcc=({grc},{gobj}) dcc=({drc},{dobj})）\n src: {src}"
            );
        }
    }
}

#[expect(dead_code)]
fn d978_the_gnu_builtin_float_type_spellings_match_gcc_by_dialect() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d978");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let forms: [(&str, &str); 14] = [
        ("F8", r#"__float128 af128;"#),
        ("F13", r#"__bf16 abf;"#),
        ("F14", r#"typedef __float128 QQ; QQ q;"#),
        ("F1", r#"_Float16 a16;"#),
        ("F2", r#"_Float32 a32;"#),
        ("F3", r#"_Float64 a64;"#),
        ("F4", r#"_Float128 a128;"#),
        ("F5", r#"_Float32x a32x;"#),
        ("F6", r#"_Float64x a64x;"#),
        ("F10", r#"_Decimal32 ad32;"#),
        ("F11", r#"_Decimal64 ad64;"#),
        ("F12", r#"_Decimal128 ad128;"#),
        ("F9", r#"__ibm128 aibm;"#),
        ("F7", r#"_Float128x a128x;"#),
    ];
    let build = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> (i32, bool) {
        let sp = tmp.join(format!("{stem}.c"));
        fs::write(&sp, src).unwrap();
        let obj = tmp.join(format!("{stem}.o"));
        fs::remove_file(&obj).ok();
        let mut cmd = Command::new(if compiler == "gcc" { "gcc" } else { dcc });
        if compiler != "gcc" {
            cmd.env("DCC_NO_PARALLEL", "1");
        }
        let r = cmd
            .args(extra)
            .arg("-c")
            .arg("-o")
            .arg(&obj)
            .arg(&sp)
            .output();
        let rc = r.map(|o| o.status.code().unwrap_or(-99)).unwrap_or(-99);
        (rc, obj.exists())
    };
    for (tag, src) in forms {
        for std in ["-std=gnu23", "-std=gnu89"] {
            let (grc, gobj) = build("gcc", &[std, "-w"], src, &format!("d978-{tag}-{std}-g"));
            let (drc, dobj) = build(dcc, &[std, "-w"], src, &format!("d978-{tag}-{std}"));
            assert_eq!(
                (drc, dobj),
                (grc, gobj),
                "D978 {tag} {std}: 档位不齐（gcc=({grc},{gobj}) dcc=({drc},{dobj})）\n src: {src}"
            );
        }
    }
    // 界外那一组现在空着：唯一一枚 `F7 _Float128x` 已按 🔴 `D979` 的现量翻成与宿主同档，
    // 于是按它自己那句闸的指令挪进上面那本 parity（挪组有痕：修前它 `gcc=(1,-) dcc=(0,OBJ)`，
    // 修后逐档 `gcc=dcc=(1,-)`；见 `.work_tmp/st_d979/post_gh_*.jsonl` 的 `G1`）。
}

#[expect(dead_code)]
fn d905_a_written_zero_bound_is_refused_as_gcc_refuses_it() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d905");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let refuse: [(&str, &str); 9] = [
        ("AA1", r#"int a[3]; int a[0];"#),
        ("AA2", r#"int a[0]; int a[3];"#),
        ("AA3", r#"int v; int v[0];"#),
        ("AA4", r#"int v[0]; int v;"#),
        ("AA10", r#"char b[] = "ab"; char b[0];"#),
        ("AA14", r#"int a[1]; int a[0];"#),
        ("B4", r#"int m[0][2]; int m[3][2];"#),
        ("B7", r#"static int s[0]; static int s[3];"#),
        ("B11", r#"int a[3]; int a[0]; int a[3];"#),
    ];
    let anchor: [(&str, &str); 19] = [
        ("AA5", r#"int a[]; int a[3];"#),
        ("AA6", r#"int a[3]; int a[];"#),
        ("AA7", r#"int a[0]; int a[0];"#),
        ("AA8", r#"extern int a[]; int a[0];"#),
        ("AA9", r#"int a[0]; extern int a[];"#),
        ("AA11", r#"int f(int a[0]); int f(int a[]) { return 0; }"#),
        ("AA12", r#"struct S { int x[0]; }; struct S { int x[]; };"#),
        ("AA13", r#"int a[0], b[0];"#),
        ("AA15", r#"typeof(int[0]) v; typeof(int[]) v;"#),
        ("B1", r#"extern int e[]; extern int e[];"#),
        ("B2", r#"int a[0];"#),
        ("B3", r#"int a[0]; int a[0];"#),
        ("B8", r#"struct S { int x[0]; };"#),
        ("B9", r#"typedef int T[0]; T v; T w;"#),
        ("B10", r#"void f(void){ int n = 3; int a[n]; }"#),
        ("B12", r#"int a[]; int a[0];"#),
        ("B13", r#"int a[0]; int a[];"#),
        ("B14", r#"int q[2]; extern int q[];"#),
        ("B15", r#"extern int r[]; int r[0];"#),
    ];
    let build = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> (i32, bool) {
        let sp = tmp.join(format!("{stem}.c"));
        fs::write(&sp, src).unwrap();
        let obj = tmp.join(format!("{stem}.o"));
        fs::remove_file(&obj).ok();
        let mut cmd = Command::new(if compiler == "gcc" { "gcc" } else { dcc });
        if compiler != "gcc" {
            cmd.env("DCC_NO_PARALLEL", "1");
        }
        let r = cmd
            .args(extra)
            .arg("-c")
            .arg("-o")
            .arg(&obj)
            .arg(&sp)
            .output();
        let rc = r.map(|o| o.status.code().unwrap_or(-99)).unwrap_or(-99);
        (rc, obj.exists())
    };
    for (tag, src) in refuse {
        for std in ["-std=gnu23", "-std=gnu89"] {
            let (grc, gobj) = build("gcc", &[std, "-w"], src, &format!("d905-r-{tag}-{std}-g"));
            let (drc, dobj) = build(dcc, &[std, "-w"], src, &format!("d905-r-{tag}-{std}"));
            assert_eq!((grc, gobj), (1, false), "D905 {tag} {std}: 宿主读法变了\n src: {src}");
            assert_eq!(
                (drc, dobj),
                (1, false),
                "D905 {tag} {std}: 假收没收到（dcc rc={drc} 落产物={dobj}）⇒ 那一枚短路还在让路\n src: {src}"
            );
        }
    }
    for (tag, src) in anchor {
        for std in ["-std=gnu23", "-std=gnu89"] {
            let (grc, gobj) = build("gcc", &[std, "-w"], src, &format!("d905-a-{tag}-{std}-g"));
            let (drc, dobj) = build(dcc, &[std], src, &format!("d905-a-{tag}-{std}"));
            assert_eq!(
                (drc, dobj),
                (grc, gobj),
                "D905 反面锚 {tag} {std}: `[]` 的补全被问掉了（gcc=({grc},{gobj}) dcc=({drc},{dobj})）\n src: {src}"
            );
        }
    }
}

#[test]
fn d979_the_unsupported_float_spelling_is_refused_as_gcc_refuses_it() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d979");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let refuse: [(&str, &str); 14] = [
        ("G1", r#"_Float128x a128x;"#),
        ("G2", r#"typedef _Float128x TT; TT t;"#),
        ("G3", r#"_Float128x f(void);"#),
        ("G4", r#"struct S { _Float128x x; };"#),
        ("G5", r#"_Float128x *p;"#),
        ("G7", r#"_Float128x arr[2];"#),
        ("H1", r#"void f(_Float128x x);"#),
        ("H2", r#"int g(void){ return (_Float128x)0 == 0; }"#),
        ("H3", r#"int h(void){ return (int)sizeof(_Float128x); }"#),
        ("H4", r#"union U { _Float128x x; };"#),
        ("H5", r#"_Float128x a, b;"#),
        ("H6", r#"typedef _Float128x TT;"#),
        ("H7", r#"void f(_Float128x x){}"#),
        ("H8", r#"_Float128x _Atomic q;"#),
    ];
    let anchor: [(&str, &str); 8] = [
        ("G8", r#"_Float32x b32x;"#),
        ("G9", r#"_Float64x b64x;"#),
        ("G10", r#"_Float128 b128;"#),
        ("G11", r#"__float128 q128;"#),
        ("G12", r#"__bf16 bf;"#),
        ("G13", r#"long double ld;"#),
        ("G14", r#"_Float64 d;"#),
        ("G6", r#"sizeof(_Float128x)"#),
    ];
    let build = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> (i32, bool) {
        let csrc = tmp.join(format!("{stem}.c"));
        fs::write(&csrc, format!("{src}\n")).unwrap();
        let obj = tmp.join(format!("{stem}.o"));
        fs::remove_file(&obj).ok();
        let mut cmd = Command::new(compiler);
        cmd.arg("-c").arg(&csrc).arg("-o").arg(&obj);
        for a in extra {
            cmd.arg(if compiler == dcc {
                (*a).to_owned()
            } else {
                gcc_arg(compiler, a)
            });
        }
        if compiler == dcc {
            cmd.env("DCC_NO_PARALLEL", "1");
        }
        let rc = cmd.output().unwrap().status.code().unwrap_or(-1);
        (rc, obj.exists() && fs::metadata(&obj).map(|m| m.len() > 0).unwrap_or(false))
    };
    for (tag, src) in refuse {
        for std in ["-std=gnu23", "-std=gnu89"] {
            let (grc, gobj) = build("gcc", &[std, "-w"], src, &format!("d979-r-{tag}-{std}-g"));
            let (drc, dobj) = build(dcc, &[std], src, &format!("d979-r-{tag}-{std}"));
            assert_eq!(
                (drc, dobj),
                (grc, gobj),
                "D979 正面 {tag} {std}: `_Float128x` 没按目标支持表拒掉（gcc=({grc},{gobj}) dcc=({drc},{dobj})）\n src: {src}"
            );
            assert_eq!((grc, gobj), (1, false), "D979 正面 {tag}: 宿主读数变了，尺要重量");
        }
    }
    for (tag, src) in anchor {
        for std in ["-std=gnu23", "-std=gnu89"] {
            let (grc, gobj) = build("gcc", &[std, "-w"], src, &format!("d979-a-{tag}-{std}-g"));
            let (drc, dobj) = build(dcc, &[std], src, &format!("d979-a-{tag}-{std}"));
            assert_eq!(
                (drc, dobj),
                (grc, gobj),
                "D979 反面锚 {tag} {std}: 支持表扩到别的拼写了（gcc=({grc},{gobj}) dcc=({drc},{dobj})）\n src: {src}"
            );
        }
    }
}

#[test]
fn d980_the_float_spelling_table_answers_per_target() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d980");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let forms: [(&str, &str); 16] = [
        ("T1", "_Float16 t16;"),           // 修前已同读
        ("T2", "_Float32 t32;"),           // 修前已同读
        ("T3", "_Float64 t64;"),           // 修前已同读
        ("T4", "_Float32x t32x;"),         // 修前已同读
        ("T5", "_Float64x t64x;"),         // 修前已同读
        ("T6", "_Float128 t128;"),         // 修前已同读
        ("T7", "_Float128x t128x;"),       // 修前已同读
        ("T8", "__float128 tf128;"),       // 修前 2 枚目标假收
        ("T9", "__bf16 tbf;"),             // 修前已同读
        ("T10", "__ibm128 tibm;"),         // 修前已同读
        ("T11", "_Decimal32 td32;"),       // 修前 1 枚目标假收
        ("T12", "_Decimal64 td64;"),       // 修前 1 枚目标假收
        ("T13", "_Decimal128 td128;"),     // 修前 1 枚目标假收
        ("T14", "long double tld;"),       // 修前已同读
        ("T15", "_Float32 _Atomic ta32;"), // 修前已同读
        ("T16", "_Float64x q[2];"),        // 修前已同读
    ];
    let arches: [(&str, &str, &str); 3] = [
        ("x86_64", "x86_64-unknown-linux-gnu", "gcc"),
        ("aarch64", "aarch64-unknown-linux-gnu", "aarch64-linux-gnu-gcc"),
        ("riscv64", "riscv64-unknown-linux-gnu", "riscv64-linux-gnu-gcc"),
    ];
    // 宿主自己的目标读数钉死（尺漂了先响在这里，不许把判据跟着改）
    let host_expect: [(&str, &str, (i32, bool)); 12] = [
        ("T8", "x86_64", (0i32, true)),
        ("T8", "aarch64", (1i32, false)),
        ("T8", "riscv64", (1i32, false)),
        ("T11", "x86_64", (0i32, true)),
        ("T11", "aarch64", (0i32, true)),
        ("T11", "riscv64", (1i32, false)),
        ("T12", "x86_64", (0i32, true)),
        ("T12", "aarch64", (0i32, true)),
        ("T12", "riscv64", (1i32, false)),
        ("T13", "x86_64", (0i32, true)),
        ("T13", "aarch64", (0i32, true)),
        ("T13", "riscv64", (1i32, false)),
    ];
    let build = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> (i32, bool) {
        let csrc = tmp.join(format!("{stem}.c"));
        fs::write(&csrc, format!("{src}\n")).unwrap();
        let obj = tmp.join(format!("{stem}.o"));
        fs::remove_file(&obj).ok();
        let mut cmd = Command::new(compiler);
        cmd.arg("-c").arg(&csrc).arg("-o").arg(&obj);
        for a in extra {
            cmd.arg(if compiler == dcc {
                (*a).to_owned()
            } else {
                gcc_arg(compiler, a)
            });
        }
        if compiler == dcc {
            cmd.env("DCC_NO_PARALLEL", "1");
        }
        let rc = cmd.output().unwrap().status.code().unwrap_or(-1);
        (rc, obj.exists() && fs::metadata(&obj).map(|m| m.len() > 0).unwrap_or(false))
    };
    for std in ["-std=gnu23", "-std=gnu89"] {
        for (tag, src) in &forms {
            for (arch, triple, hostcc) in &arches {
                let (drc, dobj) = build(
                    dcc,
                    &[std, &format!("--target={triple}")],
                    src,
                    &format!("d980-{tag}-{arch}-{std}"),
                );
                let legacy_bf16 = !gcc_is_15_or_newer(hostcc) && *tag == "T9" && *arch == "riscv64";
                if legacy_bf16 {
                    assert_eq!(
                        (drc, dobj),
                        (0, true),
                        "D980 {tag} {arch} {std}: GCC 15 基线仍要求 dcc 接受 `__bf16`"
                    );
                } else {
                    let (grc, gobj) =
                        build(hostcc, &[std, "-w"], src, &format!("d980-{tag}-{arch}-{std}-g"));
                    assert_eq!(
                        (drc, dobj),
                        (grc, gobj),
                        "D980 {tag} {arch} {std}: 目标侧读数不齐（gcc=({grc },{gobj }) dcc=({drc },{dobj })）\n src: {src}"
                    );
                }
            }
        }
    }
    for (tag, arch, want) in &host_expect {
        let src = forms.iter().find(|x| x.0 == *tag).unwrap().1;
        let hostcc = arches.iter().find(|x| x.0 == *arch).unwrap().2;
        let live = build(hostcc, &["-std=gnu23", "-w"], src, &format!("d980-anchor-{tag}-{arch}"));
        assert_eq!(
            live,
            (want.0, want.1),
            "D980: 宿主 {arch } 对 {tag } 的读数变了 ⇒ 三目标尺要重量，别改判据"
        );
    }
}

#[test]
fn d981_the_float_spelling_table_answers_on_the_arm_row_too() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d981");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let forms: [(&str, &str); 16] = [
        ("T1", "_Float16 t16;"),           // 修前 1 枚目标假收
        ("T2", "_Float32 t32;"),           // 修前已同读
        ("T3", "_Float64 t64;"),           // 修前已同读
        ("T4", "_Float32x t32x;"),         // 修前已同读
        ("T5", "_Float64x t64x;"),         // 修前 1 枚目标假收
        ("T6", "_Float128 t128;"),         // 修前 1 枚目标假收
        ("T7", "_Float128x t128x;"),       // 修前已同读
        ("T8", "__float128 tf128;"),       // 修前已同读
        ("T9", "__bf16 tbf;"),             // 修前已同读
        ("T10", "__ibm128 tibm;"),         // 修前已同读
        ("T11", "_Decimal32 td32;"),       // 修前 1 枚目标假收
        ("T12", "_Decimal64 td64;"),       // 修前 1 枚目标假收
        ("T13", "_Decimal128 td128;"),     // 修前 1 枚目标假收
        ("T14", "long double tld;"),       // 修前已同读
        ("T15", "_Float32 _Atomic ta32;"), // 修前已同读
        ("T16", "_Float64x q[2];"),        // 修前 1 枚目标假收
    ];
    let arches: [(&str, &str, &str); 4] = [
        ("x86_64", "x86_64-unknown-linux-gnu", "gcc"),
        ("aarch64", "aarch64-unknown-linux-gnu", "aarch64-linux-gnu-gcc"),
        ("riscv64", "riscv64-unknown-linux-gnu", "riscv64-linux-gnu-gcc"),
        ("arm", "arm-linux-gnueabihf", "arm-linux-gnueabihf-gcc"),
    ];
    let host_expect: [(&str, &str, (i32, bool)); 10] = [
        ("T1", "arm", (1i32, false)),
        ("T5", "arm", (1i32, false)),
        ("T6", "arm", (1i32, false)),
        ("T7", "arm", (1i32, false)),
        ("T8", "arm", (1i32, false)),
        ("T10", "arm", (1i32, false)),
        ("T11", "arm", (1i32, false)),
        ("T12", "arm", (1i32, false)),
        ("T13", "arm", (1i32, false)),
        ("T16", "arm", (1i32, false)),
    ];
    let arm_host_available = gcc_is_available("arm-linux-gnueabihf-gcc");
    let build = |compiler: &str, extra: &[&str], src: &str, stem: &str| -> (i32, bool) {
        let csrc = tmp.join(format!("{stem}.c"));
        fs::write(&csrc, format!("{src}\n")).unwrap();
        let obj = tmp.join(format!("{stem}.o"));
        fs::remove_file(&obj).ok();
        let mut cmd = Command::new(compiler);
        cmd.arg("-c").arg(&csrc).arg("-o").arg(&obj);
        for a in extra {
            cmd.arg(if compiler == dcc {
                (*a).to_owned()
            } else {
                gcc_arg(compiler, a)
            });
        }
        if compiler == dcc {
            cmd.env("DCC_NO_PARALLEL", "1");
        }
        let rc = cmd.output().unwrap().status.code().unwrap_or(-1);
        (rc, obj.exists() && fs::metadata(&obj).map(|m| m.len() > 0).unwrap_or(false))
    };
    for std in ["-std=gnu23", "-std=gnu89"] {
        for (tag, src) in &forms {
            for (arch, triple, hostcc) in &arches {
                let (drc, dobj) = build(
                    dcc,
                    &[std, &format!("--target={triple}")],
                    src,
                    &format!("d981-{tag}-{arch}-{std}"),
                );
                if *arch == "arm" && !arm_host_available {
                    let want = host_expect
                        .iter()
                        .find(|(t, a, _)| *t == *tag && *a == *arch)
                        .map(|(_, _, expected)| *expected)
                        .unwrap_or((0, true));
                    assert_eq!(
                        (drc, dobj),
                        want,
                        "D981 {tag} {arch} {std}: arm 宿主缺席时的 dcc 目标读数不齐"
                    );
                } else {
                    let legacy_bf16 =
                        !gcc_is_15_or_newer(hostcc) && *tag == "T9" && *arch == "riscv64";
                    if legacy_bf16 {
                        assert_eq!(
                            (drc, dobj),
                            (0, true),
                            "D981 {tag} {arch} {std}: GCC 15 基线仍要求 dcc 接受 `__bf16`"
                        );
                    } else {
                        let (grc, gobj) =
                            build(hostcc, &[std, "-w"], src, &format!("d981-{tag}-{arch}-{std}-g"));
                        assert_eq!(
                            (drc, dobj),
                            (grc, gobj),
                            "D981 {tag} {arch} {std}: 目标侧读数不齐（gcc=({grc},{gobj}) dcc=({drc},{dobj})）\n src: {src}"
                        );
                    }
                }
            }
        }
    }
    for (tag, arch, want) in &host_expect {
        let src = forms.iter().find(|x| x.0 == *tag).unwrap().1;
        let hostcc = arches.iter().find(|x| x.0 == *arch).unwrap().2;
        if *arch == "arm" && !arm_host_available {
            continue;
        }
        let live = build(hostcc, &["-std=gnu23", "-w"], src, &format!("d981-anchor-{tag}"));
        assert_eq!(
            live,
            (want.0, want.1),
            "D981: 宿主 {arch} 对 {tag} 的读数变了 ⇒ 尺要重量，别改判据"
        );
    }
}

#[test]
fn d919_the_function_return_qual_slot_asks_per_dialect() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d919");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    // (tag, 源, 档位, 期望 rc, 期望产物, 期望句子数) —— 全部取自 `.work_tmp/st_d919/forms_yy.tsv`
    // 这把七档尺的宿主 gcc 15.3.0 读数（机读 `yy_post_*.jsonl`）。
    let forms: [(&str, &str, &str, i32, bool, usize); 36] = [
        (
            r"Y1",
            r"const int f(void); int f(void) { return 1; }",
            "-std=gnu89",
            1i32,
            false,
            1,
        ),
        (r"Y2", r"const int f(void); int f(void);", "-std=gnu89", 1i32, false, 1),
        (
            r"Y3",
            r"const char f(void); char f(void){return 1;}",
            "-std=gnu89",
            1i32,
            false,
            1,
        ),
        (
            r"Y5",
            r"int g(const int x); int g(int x) { return x; }",
            "-std=gnu89",
            0i32,
            true,
            0,
        ),
        (
            r"Y6",
            r"const int h(void); const int h(void) { return 1; }",
            "-std=gnu89",
            0i32,
            true,
            0,
        ),
        (r"Y8", r"int m(void); const int m(void);", "-std=gnu89", 1i32, false, 1),
        (
            r"Y10",
            r"const int w(void) { return 1; } int w(void) { return 2; }",
            "-std=gnu89",
            1i32,
            false,
            1,
        ),
        (r"Y12", r"const int s(void);", "-std=gnu89", 0i32, true, 0),
        (r"Y13", r"_Atomic int aq(void); int aq(void);", "-std=gnu89", 1i32, false, 1),
        (
            r"Y16",
            r"static const int sf(void); static int sf(void){return 1;}",
            "-std=gnu89",
            1i32,
            false,
            1,
        ),
        (
            r"Y18",
            r"int main(void){ const int bf(void); int bf(void); return 0; }",
            "-std=gnu89",
            1i32,
            false,
            1,
        ),
        (
            r"Y20",
            r"unsigned const int uf(void); int uf(void){return 1;}",
            "-std=gnu89",
            1i32,
            false,
            1,
        ),
        (
            r"Y1",
            r"const int f(void); int f(void) { return 1; }",
            "-std=c11",
            0i32,
            true,
            0,
        ),
        (r"Y2", r"const int f(void); int f(void);", "-std=c11", 0i32, true, 0),
        (r"Y3", r"const char f(void); char f(void){return 1;}", "-std=c11", 0i32, true, 0),
        (
            r"Y5",
            r"int g(const int x); int g(int x) { return x; }",
            "-std=c11",
            0i32,
            true,
            0,
        ),
        (
            r"Y6",
            r"const int h(void); const int h(void) { return 1; }",
            "-std=c11",
            0i32,
            true,
            0,
        ),
        (r"Y8", r"int m(void); const int m(void);", "-std=c11", 0i32, true, 0),
        (
            r"Y10",
            r"const int w(void) { return 1; } int w(void) { return 2; }",
            "-std=c11",
            1i32,
            false,
            1,
        ),
        (r"Y12", r"const int s(void);", "-std=c11", 0i32, true, 0),
        (r"Y13", r"_Atomic int aq(void); int aq(void);", "-std=c11", 1i32, false, 1),
        (
            r"Y16",
            r"static const int sf(void); static int sf(void){return 1;}",
            "-std=c11",
            0i32,
            true,
            0,
        ),
        (
            r"Y18",
            r"int main(void){ const int bf(void); int bf(void); return 0; }",
            "-std=c11",
            0i32,
            true,
            0,
        ),
        (
            r"Y20",
            r"unsigned const int uf(void); int uf(void){return 1;}",
            "-std=c11",
            1i32,
            false,
            1,
        ),
        (
            r"Y1",
            r"const int f(void); int f(void) { return 1; }",
            "-std=gnu23",
            0i32,
            true,
            0,
        ),
        (r"Y2", r"const int f(void); int f(void);", "-std=gnu23", 0i32, true, 0),
        (
            r"Y3",
            r"const char f(void); char f(void){return 1;}",
            "-std=gnu23",
            0i32,
            true,
            0,
        ),
        (
            r"Y5",
            r"int g(const int x); int g(int x) { return x; }",
            "-std=gnu23",
            0i32,
            true,
            0,
        ),
        (
            r"Y6",
            r"const int h(void); const int h(void) { return 1; }",
            "-std=gnu23",
            0i32,
            true,
            0,
        ),
        (r"Y8", r"int m(void); const int m(void);", "-std=gnu23", 0i32, true, 0),
        (
            r"Y10",
            r"const int w(void) { return 1; } int w(void) { return 2; }",
            "-std=gnu23",
            1i32,
            false,
            1,
        ),
        (r"Y12", r"const int s(void);", "-std=gnu23", 0i32, true, 0),
        (r"Y13", r"_Atomic int aq(void); int aq(void);", "-std=gnu23", 0i32, true, 0),
        (
            r"Y16",
            r"static const int sf(void); static int sf(void){return 1;}",
            "-std=gnu23",
            0i32,
            true,
            0,
        ),
        (
            r"Y18",
            r"int main(void){ const int bf(void); int bf(void); return 0; }",
            "-std=gnu23",
            0i32,
            true,
            0,
        ),
        (
            r"Y20",
            r"unsigned const int uf(void); int uf(void){return 1;}",
            "-std=gnu23",
            1i32,
            false,
            1,
        ),
    ];
    let mut host = 0usize;
    for (tag, src, std, want_rc, want_obj, want_n) in &forms {
        let csrc = tmp.join(format!("{tag}.c"));
        fs::write(&csrc, format!("{src}\n")).unwrap();
        let obj = tmp.join(format!("{tag}.o"));
        fs::remove_file(&obj).ok();
        let out = Command::new(dcc)
            .env("DCC_NO_PARALLEL", "1")
            .args(std.split(' '))
            .arg("-c")
            .arg(&csrc)
            .arg("-o")
            .arg(&obj)
            .output()
            .unwrap();
        let rc = out.status.code().unwrap_or(-1);
        let made = obj.exists() && obj.metadata().map(|m| m.len() > 0).unwrap_or(false);
        let text = String::from_utf8_lossy(&out.stderr).to_string()
            + &String::from_utf8_lossy(&out.stdout);
        let n = text.lines().filter(|l| l.starts_with("error[")).count();
        assert_eq!((rc, made, n), (*want_rc, *want_obj, *want_n), "{tag} {std} 源 {src}");
        host += 1;
    }
    assert_eq!(host, 36, "腿一枚都不许空过");
}

#[expect(dead_code)]
fn d987_writing_a_read_only_global_is_refused_both_modes() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d987");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let forms: [(&str, &str); 12] = [
        ("R1", "const int g; int main(void){ g = 2; return 0; }"),
        ("R2", "const int g = 1; int main(void){ g = 2; return 0; }"),
        ("R3", "static const int s = 1; int f(void){ s += 1; return s; }"),
        ("R4", "const char *const q; int f(void){ q = 0; return 0; }"),
        ("R5", "int buf[2]; const int n; int f(void){ buf[n = 1] = 2; return 0; }"),
        ("R6", "int main(void){ const int c; c = 2; return 0; }"),
        ("R7", "const int g; int f(void){ int g; g = 1; return g; }"),
        ("R8", "const int arr[2]; int f(void){ arr[0] = 1; return 0; }"),
        ("R9", "const int g; int f(void){ return (g = 1); }"),
        ("R10", "const int g; void f(void){ g++; }"),
        ("R11", "extern const int ex; int f(void){ ex = 1; return 0; }"),
        ("R12", "const int g = 1; int f(void){ int h = g; return h; }"),
    ];
    let host_expect: [(i32, bool, usize); 24] = [
        (1i32, false, 1usize), // R1 ← gnu23
        (1i32, false, 1usize), // R2 ← gnu23
        (1i32, false, 1usize), // R3 ← gnu23
        (1i32, false, 1usize), // R4 ← gnu23
        (1i32, false, 1usize), // R5 ← gnu23
        (1i32, false, 1usize), // R6 ← gnu23
        (0i32, true, 0usize),  // R7 ← gnu23
        (1i32, false, 1usize), // R8 ← gnu23
        (1i32, false, 1usize), // R9 ← gnu23
        (1i32, false, 1usize), // R10 ← gnu23
        (1i32, false, 1usize), // R11 ← gnu23
        (0i32, true, 0usize),  // R12 ← gnu23
        (1i32, false, 1usize), // R1 ← gnu89
        (1i32, false, 1usize), // R2 ← gnu89
        (1i32, false, 1usize), // R3 ← gnu89
        (1i32, false, 1usize), // R4 ← gnu89
        (1i32, false, 1usize), // R5 ← gnu89
        (1i32, false, 1usize), // R6 ← gnu89
        (0i32, true, 0usize),  // R7 ← gnu89
        (1i32, false, 1usize), // R8 ← gnu89
        (1i32, false, 1usize), // R9 ← gnu89
        (1i32, false, 1usize), // R10 ← gnu89
        (1i32, false, 1usize), // R11 ← gnu89
        (0i32, true, 0usize),  // R12 ← gnu89
    ];
    let mut n = 0usize;
    for (std, idx) in [("-std=gnu23", 0usize), ("-std=gnu89", 12)] {
        for (i, (tag, src)) in forms.iter().enumerate() {
            let want = host_expect[i + idx];
            let csrc = tmp.join(format!("{tag}{}.c", idx));
            fs::write(&csrc, format!("{src}\n")).unwrap();
            let obj = tmp.join(format!("{tag}{}.o", idx));
            fs::remove_file(&obj).ok();
            let out = Command::new(dcc)
                .env("DCC_NO_PARALLEL", "1")
                .args(std.split(' '))
                .arg("-c")
                .arg(&csrc)
                .arg("-o")
                .arg(&obj)
                .output()
                .unwrap();
            let rc = out.status.code().unwrap_or(-1);
            let made = obj.exists() && obj.metadata().map(|m| m.len() > 0).unwrap_or(false);
            let text = String::from_utf8_lossy(&out.stderr).to_string()
                + &String::from_utf8_lossy(&out.stdout);
            let got = text.lines().filter(|l| l.starts_with("error[")).count();
            assert_eq!(
                (rc, made, got),
                want,
                "{tag} {std} 源 {src}（宿主读数；残面三枚按 🔴 `D988` 站改钉搬进正面组）"
            );
            n += 1;
        }
    }
    assert_eq!(n, 24, "腿一枚都不许空过");
}

#[expect(dead_code)]
fn d984_the_typedef_quals_it_carries_itself_fold_into_the_specifier_slot() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d984");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let forms: [(&str, &str); 21] = [
        ("Z1", "typedef const int T; T v; int v;"),
        ("Z2", "typedef const int T; T f(void); int f(void){return 1;}"),
        ("Z3", "typedef volatile int T; T w(void); int w(void){return 1;}"),
        ("Z4", "typedef const int T; T v; const int v;"),
        ("Z5", "typedef const int T; T (*p)(void); int (*p)(void);"),
        ("Z6", "typedef int T; const T v; int v;"),
        ("Z8", "typedef const int T; T g(void) { return 1; } int g(void) { return 2; }"),
        ("Z9", "typedef const int T; T v; int main(void){ v = 1; return 0; }"),
        ("Z10", "typedef const int T; T v = 1; int main(void){ return v; }"),
        ("Z11", "typedef const int CI; typedef CI CJ; CJ v; int v;"),
        ("Z12", "typedef const int T; int f(void){ T v; v = 1; return 0; }"),
        ("Z13", "typedef const int T; T arr[2]; int f(void){ return arr[0]; }"),
        ("Z14", "typedef const int *T; T p; int p;"),
        ("Z15", "typedef volatile int V; V v; volatile int v;"),
        ("Z16", "typedef const int *T; T p; int main(void){ p = 0; return 0; }"),
        ("Z17", "typedef const int A[2]; A a; int f(void){ a[0] = 1; return 0; }"),
        ("Z18", "typedef const int T; T v; void f(void){ T w; v = 1; w = 2; }"),
        ("Z19", "typedef const int *T; T f(void); int *f(void);"),
        ("Z20", "typedef const int T; T *p; int *p;"),
        ("Z21", "typedef const int *T; T f(void); const int *f(void);"),
        (
            "Z22",
            "typedef const int *T; T v; const int *w; int main(void){ v = w; return 0; }",
        ),
    ];
    // 宿主读数按 [档 × 形] 展平：(rc, 落不落产物, error 句数)
    let host_expect: [(i32, bool, usize); 189] = [
        (1i32, false, 1usize), // Z1 ← gnu23
        (0i32, true, 0usize),  // Z2 ← gnu23
        (0i32, true, 0usize),  // Z3 ← gnu23
        (0i32, true, 0usize),  // Z4 ← gnu23
        (0i32, true, 0usize),  // Z5 ← gnu23
        (1i32, false, 1usize), // Z6 ← gnu23
        (1i32, false, 1usize), // Z8 ← gnu23
        (1i32, false, 1usize), // Z9 ← gnu23
        (0i32, true, 0usize),  // Z10 ← gnu23
        (1i32, false, 1usize), // Z11 ← gnu23
        (1i32, false, 1usize), // Z12 ← gnu23
        (0i32, true, 0usize),  // Z13 ← gnu23
        (1i32, false, 1usize), // Z14 ← gnu23
        (0i32, true, 0usize),  // Z15 ← gnu23
        (0i32, true, 0usize),  // Z16 ← gnu23
        (1i32, false, 1usize), // Z17 ← gnu23
        (1i32, false, 2usize), // Z18 ← gnu23
        (1i32, false, 1usize), // Z19 ← gnu23
        (1i32, false, 1usize), // Z20 ← gnu23
        (0i32, true, 0usize),  // Z21 ← gnu23
        (0i32, true, 0usize),  // Z22 ← gnu23
        (1i32, false, 1usize), // Z1 ← gnu17
        (0i32, true, 0usize),  // Z2 ← gnu17
        (0i32, true, 0usize),  // Z3 ← gnu17
        (0i32, true, 0usize),  // Z4 ← gnu17
        (0i32, true, 0usize),  // Z5 ← gnu17
        (1i32, false, 1usize), // Z6 ← gnu17
        (1i32, false, 1usize), // Z8 ← gnu17
        (1i32, false, 1usize), // Z9 ← gnu17
        (0i32, true, 0usize),  // Z10 ← gnu17
        (1i32, false, 1usize), // Z11 ← gnu17
        (1i32, false, 1usize), // Z12 ← gnu17
        (0i32, true, 0usize),  // Z13 ← gnu17
        (1i32, false, 1usize), // Z14 ← gnu17
        (0i32, true, 0usize),  // Z15 ← gnu17
        (0i32, true, 0usize),  // Z16 ← gnu17
        (1i32, false, 1usize), // Z17 ← gnu17
        (1i32, false, 2usize), // Z18 ← gnu17
        (1i32, false, 1usize), // Z19 ← gnu17
        (1i32, false, 1usize), // Z20 ← gnu17
        (0i32, true, 0usize),  // Z21 ← gnu17
        (0i32, true, 0usize),  // Z22 ← gnu17
        (1i32, false, 1usize), // Z1 ← gnu11
        (0i32, true, 0usize),  // Z2 ← gnu11
        (0i32, true, 0usize),  // Z3 ← gnu11
        (0i32, true, 0usize),  // Z4 ← gnu11
        (0i32, true, 0usize),  // Z5 ← gnu11
        (1i32, false, 1usize), // Z6 ← gnu11
        (1i32, false, 1usize), // Z8 ← gnu11
        (1i32, false, 1usize), // Z9 ← gnu11
        (0i32, true, 0usize),  // Z10 ← gnu11
        (1i32, false, 1usize), // Z11 ← gnu11
        (1i32, false, 1usize), // Z12 ← gnu11
        (0i32, true, 0usize),  // Z13 ← gnu11
        (1i32, false, 1usize), // Z14 ← gnu11
        (0i32, true, 0usize),  // Z15 ← gnu11
        (0i32, true, 0usize),  // Z16 ← gnu11
        (1i32, false, 1usize), // Z17 ← gnu11
        (1i32, false, 2usize), // Z18 ← gnu11
        (1i32, false, 1usize), // Z19 ← gnu11
        (1i32, false, 1usize), // Z20 ← gnu11
        (0i32, true, 0usize),  // Z21 ← gnu11
        (0i32, true, 0usize),  // Z22 ← gnu11
        (1i32, false, 1usize), // Z1 ← gnu89
        (1i32, false, 1usize), // Z2 ← gnu89
        (0i32, true, 0usize),  // Z3 ← gnu89
        (0i32, true, 0usize),  // Z4 ← gnu89
        (1i32, false, 1usize), // Z5 ← gnu89
        (1i32, false, 1usize), // Z6 ← gnu89
        (1i32, false, 1usize), // Z8 ← gnu89
        (1i32, false, 1usize), // Z9 ← gnu89
        (0i32, true, 0usize),  // Z10 ← gnu89
        (1i32, false, 1usize), // Z11 ← gnu89
        (1i32, false, 1usize), // Z12 ← gnu89
        (0i32, true, 0usize),  // Z13 ← gnu89
        (1i32, false, 1usize), // Z14 ← gnu89
        (0i32, true, 0usize),  // Z15 ← gnu89
        (0i32, true, 0usize),  // Z16 ← gnu89
        (1i32, false, 1usize), // Z17 ← gnu89
        (1i32, false, 2usize), // Z18 ← gnu89
        (1i32, false, 1usize), // Z19 ← gnu89
        (1i32, false, 1usize), // Z20 ← gnu89
        (0i32, true, 0usize),  // Z21 ← gnu89
        (0i32, true, 0usize),  // Z22 ← gnu89
        (1i32, false, 1usize), // Z1 ← c23
        (0i32, true, 0usize),  // Z2 ← c23
        (0i32, true, 0usize),  // Z3 ← c23
        (0i32, true, 0usize),  // Z4 ← c23
        (0i32, true, 0usize),  // Z5 ← c23
        (1i32, false, 1usize), // Z6 ← c23
        (1i32, false, 1usize), // Z8 ← c23
        (1i32, false, 1usize), // Z9 ← c23
        (0i32, true, 0usize),  // Z10 ← c23
        (1i32, false, 1usize), // Z11 ← c23
        (1i32, false, 1usize), // Z12 ← c23
        (0i32, true, 0usize),  // Z13 ← c23
        (1i32, false, 1usize), // Z14 ← c23
        (0i32, true, 0usize),  // Z15 ← c23
        (0i32, true, 0usize),  // Z16 ← c23
        (1i32, false, 1usize), // Z17 ← c23
        (1i32, false, 2usize), // Z18 ← c23
        (1i32, false, 1usize), // Z19 ← c23
        (1i32, false, 1usize), // Z20 ← c23
        (0i32, true, 0usize),  // Z21 ← c23
        (0i32, true, 0usize),  // Z22 ← c23
        (1i32, false, 1usize), // Z1 ← c17
        (0i32, true, 0usize),  // Z2 ← c17
        (0i32, true, 0usize),  // Z3 ← c17
        (0i32, true, 0usize),  // Z4 ← c17
        (0i32, true, 0usize),  // Z5 ← c17
        (1i32, false, 1usize), // Z6 ← c17
        (1i32, false, 1usize), // Z8 ← c17
        (1i32, false, 1usize), // Z9 ← c17
        (0i32, true, 0usize),  // Z10 ← c17
        (1i32, false, 1usize), // Z11 ← c17
        (1i32, false, 1usize), // Z12 ← c17
        (0i32, true, 0usize),  // Z13 ← c17
        (1i32, false, 1usize), // Z14 ← c17
        (0i32, true, 0usize),  // Z15 ← c17
        (0i32, true, 0usize),  // Z16 ← c17
        (1i32, false, 1usize), // Z17 ← c17
        (1i32, false, 2usize), // Z18 ← c17
        (1i32, false, 1usize), // Z19 ← c17
        (1i32, false, 1usize), // Z20 ← c17
        (0i32, true, 0usize),  // Z21 ← c17
        (0i32, true, 0usize),  // Z22 ← c17
        (1i32, false, 1usize), // Z1 ← c11
        (0i32, true, 0usize),  // Z2 ← c11
        (0i32, true, 0usize),  // Z3 ← c11
        (0i32, true, 0usize),  // Z4 ← c11
        (0i32, true, 0usize),  // Z5 ← c11
        (1i32, false, 1usize), // Z6 ← c11
        (1i32, false, 1usize), // Z8 ← c11
        (1i32, false, 1usize), // Z9 ← c11
        (0i32, true, 0usize),  // Z10 ← c11
        (1i32, false, 1usize), // Z11 ← c11
        (1i32, false, 1usize), // Z12 ← c11
        (0i32, true, 0usize),  // Z13 ← c11
        (1i32, false, 1usize), // Z14 ← c11
        (0i32, true, 0usize),  // Z15 ← c11
        (0i32, true, 0usize),  // Z16 ← c11
        (1i32, false, 1usize), // Z17 ← c11
        (1i32, false, 2usize), // Z18 ← c11
        (1i32, false, 1usize), // Z19 ← c11
        (1i32, false, 1usize), // Z20 ← c11
        (0i32, true, 0usize),  // Z21 ← c11
        (0i32, true, 0usize),  // Z22 ← c11
        (1i32, false, 1usize), // Z1 ← c99
        (1i32, false, 1usize), // Z2 ← c99
        (0i32, true, 0usize),  // Z3 ← c99
        (0i32, true, 0usize),  // Z4 ← c99
        (1i32, false, 1usize), // Z5 ← c99
        (1i32, false, 1usize), // Z6 ← c99
        (1i32, false, 1usize), // Z8 ← c99
        (1i32, false, 1usize), // Z9 ← c99
        (0i32, true, 0usize),  // Z10 ← c99
        (1i32, false, 1usize), // Z11 ← c99
        (1i32, false, 1usize), // Z12 ← c99
        (0i32, true, 0usize),  // Z13 ← c99
        (1i32, false, 1usize), // Z14 ← c99
        (0i32, true, 0usize),  // Z15 ← c99
        (0i32, true, 0usize),  // Z16 ← c99
        (1i32, false, 1usize), // Z17 ← c99
        (1i32, false, 2usize), // Z18 ← c99
        (1i32, false, 1usize), // Z19 ← c99
        (1i32, false, 1usize), // Z20 ← c99
        (0i32, true, 0usize),  // Z21 ← c99
        (0i32, true, 0usize),  // Z22 ← c99
        (1i32, false, 1usize), // Z1 ← c89
        (1i32, false, 1usize), // Z2 ← c89
        (0i32, true, 0usize),  // Z3 ← c89
        (0i32, true, 0usize),  // Z4 ← c89
        (1i32, false, 1usize), // Z5 ← c89
        (1i32, false, 1usize), // Z6 ← c89
        (1i32, false, 1usize), // Z8 ← c89
        (1i32, false, 1usize), // Z9 ← c89
        (0i32, true, 0usize),  // Z10 ← c89
        (1i32, false, 1usize), // Z11 ← c89
        (1i32, false, 1usize), // Z12 ← c89
        (0i32, true, 0usize),  // Z13 ← c89
        (1i32, false, 1usize), // Z14 ← c89
        (0i32, true, 0usize),  // Z15 ← c89
        (0i32, true, 0usize),  // Z16 ← c89
        (1i32, false, 1usize), // Z17 ← c89
        (1i32, false, 2usize), // Z18 ← c89
        (1i32, false, 1usize), // Z19 ← c89
        (1i32, false, 1usize), // Z20 ← c89
        (0i32, true, 0usize),  // Z21 ← c89
        (0i32, true, 0usize),  // Z22 ← c89
    ];
    // 改钉留痕（🔴 `D988` 站）：`Z17`（别名指数组 ⇒ 下标那一层的元素写）九档原在哨兵表里；
    // `.work_tmp/st_d984/nb_*.jsonl`（三档）与 `nb9_*.jsonl`（另六档）现量九档都与宿主同 `rc` 同产物
    // （只剩引号拼法之差 ⇒ 归 ⚪ `D955`）⇒ 九枚从哨兵搬进正面组（期望本就取自宿主），
    // 哨兵只剩 `Z5`（指针指函数那一格，🟡 `D919` 家）三档。
    // 残面那三枚（`Z5` 在 Keep 那一族三档）由下面的哨兵负责 ⇒ 这里跳过并计数，不许静默少一枚。
    let residual_cells: [(&str, &str); 3] =
        [("Z5", "-std=gnu89"), ("Z5", "-std=c99"), ("Z5", "-std=c89")];
    let mut n = 0usize;
    let mut skipped = 0usize;
    for (di, std) in [
        "-std=gnu23",
        "-std=gnu17",
        "-std=gnu11",
        "-std=gnu89",
        "-std=c23",
        "-std=c17",
        "-std=c11",
        "-std=c99",
        "-std=c89",
    ]
    .iter()
    .enumerate()
    {
        for (i, (tag, src)) in forms.iter().enumerate() {
            if residual_cells.contains(&(*tag, *std)) {
                skipped += 1;
                continue;
            }
            let (want_rc, want_obj, want_n) = host_expect[i + di * 21];
            let stem = format!("{tag}-{}", std.replace("-std=", ""));
            let csrc = tmp.join(format!("{stem}.c"));
            fs::write(&csrc, format!("{src}\n")).unwrap();
            let obj = tmp.join(format!("{stem}.o"));
            fs::remove_file(&obj).ok();
            let out = Command::new(dcc)
                .env("DCC_NO_PARALLEL", "1")
                .args(std.split(' '))
                .arg("-c")
                .arg(&csrc)
                .arg("-o")
                .arg(&obj)
                .output()
                .unwrap();
            let rc = out.status.code().unwrap_or(-1);
            let made = obj.exists() && obj.metadata().map(|m| m.len() > 0).unwrap_or(false);
            let text = String::from_utf8_lossy(&out.stderr).to_string()
                + &String::from_utf8_lossy(&out.stdout);
            let got = text.lines().filter(|l| l.starts_with("error[")).count();
            assert_eq!(
                (rc, made, got),
                (want_rc, want_obj, want_n),
                "{tag} {std} 源 {src}（修前本站在 99 枚格里假收/过拒 ⇒ 期望全取自宿主）"
            );
            n += 1;
        }
    }
    assert_eq!((n, skipped), (186, 3), "腿一枚都不许空过");
    // 残面哨兵（钉住**当前的错**）：只剩 `Z5` = 指针指函数那一枚座位（`T (*p)(void)`）——
    // 同一判据的另一格，由 🟡 `D919` 那本收（它的 `Y11` 哨兵同指这里）⇒ 修好时这里会红着提醒搬组。
    // 方向由数据定：宿主硬错而本站收下 = 假收；宿主收下而本站硬拒 = 过拒。
    for (std, tag, src, host_rejects) in [
        ("-std=gnu89", "Z5", "typedef const int T; T (*p)(void); int (*p)(void);", true),
        ("-std=c99", "Z5", "typedef const int T; T (*p)(void); int (*p)(void);", true),
        ("-std=c89", "Z5", "typedef const int T; T (*p)(void); int (*p)(void);", true),
    ] {
        let csrc = tmp.join(format!("{tag}-{std}-res.c"));
        fs::write(&csrc, format!("{src}\n")).unwrap();
        let gobj = tmp.join(format!("{tag}-{std}-gcc.o"));
        let dobj = tmp.join(format!("{tag}-{std}-dcc.o"));
        fs::remove_file(&gobj).ok();
        fs::remove_file(&dobj).ok();
        let g = host_gcc_command()
            .args(std.split(' '))
            .args(["-c", "-o"])
            .arg(&gobj)
            .arg(&csrc)
            .output()
            .unwrap();
        let d = Command::new(dcc)
            .env("DCC_NO_PARALLEL", "1")
            .args(std.split(' '))
            .arg("-c")
            .arg(&csrc)
            .arg("-o")
            .arg(&dobj)
            .output()
            .unwrap();
        if host_rejects {
            assert!(
                !g.status.success() && d.status.success() && dobj.exists(),
                "{tag} {std}: 哨兵要求宿主硬错而本站仍收下（源 {src}）"
            );
        } else {
            assert!(
                g.status.success() && !d.status.success(),
                "{tag} {std}: 哨兵要求宿主收下而本站硬拒（源 {src}）= 过拒"
            );
        }
    }
}

#[expect(dead_code)]
fn d903_the_qual_below_the_first_star_reaches_the_pointee() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d903");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let forms: [(&str, &str); 23] = [
        ("P1", "const char *p; char *p;"),
        ("P2", "char *p; const char *p;"),
        ("P3", "volatile int *p; int *p;"),
        ("P4", "int *p; volatile int *p;"),
        ("P5", "const char **p; char **p;"),
        ("P6", "const char *p; const char *p;"),
        ("P7", "char *p; char *p;"),
        ("P8", "const char *p;"),
        ("P9", "int main(void){ const char *p; char *p; return 0; }"),
        ("P10", "const char *f(void); char *f(void);"),
        ("P11", "struct S { const char *p; };"),
        ("P12", "const char *p; char **p;"),
        ("P13", "const char *p; volatile char *p;"),
        ("P14", "char *const p; char *q;"),
        ("P15", "char const *p; char *p;"),
        ("P16", "const int *p; int main(void){ *p = 1; return 0; }"),
        ("P17", "int *p; int main(void){ *p = 1; return 0; }"),
        ("P18", "const int *p; int main(void){ p = 0; return 0; }"),
        ("P19", "typedef const int *T; T p; int *p;"),
        ("P20", "typedef const int *T; T p; const int *p;"),
        ("P21", "typedef const int *T; T f(void); const int *f(void);"),
        ("P22", "const int *const p; int *p;"),
        ("P23", "int f(const int x); int f(int x);"),
    ];
    let host_expect: [(i32, bool, usize); 69] = [
        (1i32, false, 1usize), // P1 ← gnu23
        (1i32, false, 1usize), // P2 ← gnu23
        (1i32, false, 1usize), // P3 ← gnu23
        (1i32, false, 1usize), // P4 ← gnu23
        (1i32, false, 1usize), // P5 ← gnu23
        (0i32, true, 0usize),  // P6 ← gnu23
        (0i32, true, 0usize),  // P7 ← gnu23
        (0i32, true, 0usize),  // P8 ← gnu23
        (1i32, false, 1usize), // P9 ← gnu23
        (1i32, false, 1usize), // P10 ← gnu23
        (0i32, true, 0usize),  // P11 ← gnu23
        (1i32, false, 1usize), // P12 ← gnu23
        (1i32, false, 1usize), // P13 ← gnu23
        (0i32, true, 0usize),  // P14 ← gnu23
        (1i32, false, 1usize), // P15 ← gnu23
        (1i32, false, 1usize), // P16 ← gnu23
        (0i32, true, 0usize),  // P17 ← gnu23
        (0i32, true, 0usize),  // P18 ← gnu23
        (1i32, false, 1usize), // P19 ← gnu23
        (0i32, true, 0usize),  // P20 ← gnu23
        (0i32, true, 0usize),  // P21 ← gnu23
        (1i32, false, 1usize), // P22 ← gnu23
        (0i32, true, 0usize),  // P23 ← gnu23
        (1i32, false, 1usize), // P1 ← c11
        (1i32, false, 1usize), // P2 ← c11
        (1i32, false, 1usize), // P3 ← c11
        (1i32, false, 1usize), // P4 ← c11
        (1i32, false, 1usize), // P5 ← c11
        (0i32, true, 0usize),  // P6 ← c11
        (0i32, true, 0usize),  // P7 ← c11
        (0i32, true, 0usize),  // P8 ← c11
        (1i32, false, 1usize), // P9 ← c11
        (1i32, false, 1usize), // P10 ← c11
        (0i32, true, 0usize),  // P11 ← c11
        (1i32, false, 1usize), // P12 ← c11
        (1i32, false, 1usize), // P13 ← c11
        (0i32, true, 0usize),  // P14 ← c11
        (1i32, false, 1usize), // P15 ← c11
        (1i32, false, 1usize), // P16 ← c11
        (0i32, true, 0usize),  // P17 ← c11
        (0i32, true, 0usize),  // P18 ← c11
        (1i32, false, 1usize), // P19 ← c11
        (0i32, true, 0usize),  // P20 ← c11
        (0i32, true, 0usize),  // P21 ← c11
        (1i32, false, 1usize), // P22 ← c11
        (0i32, true, 0usize),  // P23 ← c11
        (1i32, false, 1usize), // P1 ← gnu89
        (1i32, false, 1usize), // P2 ← gnu89
        (1i32, false, 1usize), // P3 ← gnu89
        (1i32, false, 1usize), // P4 ← gnu89
        (1i32, false, 1usize), // P5 ← gnu89
        (0i32, true, 0usize),  // P6 ← gnu89
        (0i32, true, 0usize),  // P7 ← gnu89
        (0i32, true, 0usize),  // P8 ← gnu89
        (1i32, false, 1usize), // P9 ← gnu89
        (1i32, false, 1usize), // P10 ← gnu89
        (0i32, true, 0usize),  // P11 ← gnu89
        (1i32, false, 1usize), // P12 ← gnu89
        (1i32, false, 1usize), // P13 ← gnu89
        (0i32, true, 0usize),  // P14 ← gnu89
        (1i32, false, 1usize), // P15 ← gnu89
        (1i32, false, 1usize), // P16 ← gnu89
        (0i32, true, 0usize),  // P17 ← gnu89
        (0i32, true, 0usize),  // P18 ← gnu89
        (1i32, false, 1usize), // P19 ← gnu89
        (0i32, true, 0usize),  // P20 ← gnu89
        (0i32, true, 0usize),  // P21 ← gnu89
        (1i32, false, 1usize), // P22 ← gnu89
        (0i32, true, 0usize),  // P23 ← gnu89
    ];
    // 改钉留痕（🔴 `D988` 站）：`P16`（写**穿过**所指那一层，`*p = 1`）原是这条腿的残面哨兵；
    // `.work_tmp/st_d903/nb_{gnu23,c11,gnu89}.jsonl` 现量三档都与宿主同 `rc` 同产物同句数
    // （只剩引号拼法之差 ⇒ 归 ⚪ `D955`）⇒ 三枚从哨兵搬进正面组（期望本就取自宿主的 `host_expect`
    // 表），哨兵循环随之摘掉。
    let residual_cells: [(&str, &str); 0] = [];
    let mut n = 0usize;
    let mut skipped = 0usize;
    for (di, std) in ["-std=gnu23", "-std=c11", "-std=gnu89"].iter().enumerate() {
        for (i, (tag, src)) in forms.iter().enumerate() {
            if residual_cells.contains(&(*tag, *std)) {
                skipped += 1;
                continue;
            }
            let (want_rc, want_obj, want_n) = host_expect[i + di * 23];
            let stem = format!("{tag}-{}", std.replace("-std=", ""));
            let csrc = tmp.join(format!("{stem}.c"));
            fs::write(&csrc, format!("{src}\n")).unwrap();
            let obj = tmp.join(format!("{stem}.o"));
            fs::remove_file(&obj).ok();
            let out = Command::new(dcc)
                .env("DCC_NO_PARALLEL", "1")
                .args(std.split(' '))
                .arg("-c")
                .arg(&csrc)
                .arg("-o")
                .arg(&obj)
                .output()
                .unwrap();
            let rc = out.status.code().unwrap_or(-1);
            let made = obj.exists() && obj.metadata().map(|m| m.len() > 0).unwrap_or(false);
            let text = String::from_utf8_lossy(&out.stderr).to_string()
                + &String::from_utf8_lossy(&out.stdout);
            let got = text.lines().filter(|l| l.starts_with("error[")).count();
            assert_eq!(
                (rc, made, got),
                (want_rc, want_obj, want_n),
                "{tag} {std} 源 {src}（修前本站在 33 枚格子里假收 ⇒ 期望全取自宿主）"
            );
            n += 1;
        }
    }
    assert_eq!((n, skipped), (69, 0), "腿一枚都不许空过");
}

#[expect(dead_code)]
fn d988_writing_through_a_read_only_layer_is_refused() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d988");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let forms: [(&str, &str); 25] = [
        ("W1", r#"const int g; int f(void){ g = 1; return 0; }"#),
        ("W2", r#"const int arr[2]; int f(void){ arr[0] = 1; return 0; }"#),
        ("W3", r#"const int arr[2]; int f(void){ arr[0]++; return 0; }"#),
        ("W4", r#"const int arr[2]; int f(void){ arr[0] += 1; return 0; }"#),
        ("W5", r#"const int *p; int f(void){ *p = 1; return 0; }"#),
        ("W6", r#"const int *p; int f(void){ *p += 1; return 0; }"#),
        ("W7", r#"const int *p; int f(void){ ++(*p); return 0; }"#),
        ("W8", r#"const char *s; int f(void){ *s = 1; return 0; }"#),
        ("W9", r#"const char *const q; int f(void){ q = 0; return 0; }"#),
        ("W10", r#"const char *q; int f(void){ q = 0; return 0; }"#),
        ("W11", r#"const int g; void f(void){ g++; }"#),
        ("W12", r#"const int g; void f(void){ g--; }"#),
        (
            "W13",
            r#"struct S { int a; }; const struct S x; int f(void){ x.a = 1; return 0; }"#,
        ),
        (
            "W14",
            r#"struct S { int a; }; const struct S *sp; int f(void){ sp->a = 1; return 0; }"#,
        ),
        (
            "W15",
            r#"struct S { int a; }; struct S y; const struct S x; int f(void){ x = y; return 0; }"#,
        ),
        ("W16", r#"typedef const int A[2]; A a; int f(void){ a[0] = 1; return 0; }"#),
        ("W17", r#"extern const int ex; int f(void){ ex = 1; return 0; }"#),
        ("W18", r#"int arr[2]; int f(void){ arr[0] = 1; return 0; }"#),
        ("W19", r#"struct S { int a; }; struct S x; int f(void){ x.a = 1; return 0; }"#),
        ("W20", r#"int *p; int f(void){ *p = 1; return 0; }"#),
        ("W21", r#"const int g = 1; int f(void){ int h = g; return h; }"#),
        ("W22", r#"int arr[2]; int f(void){ arr[0]++; return 0; }"#),
        ("W23", r#"volatile int v; int f(void){ v = 1; return 0; }"#),
        ("W24", r#"const int **pp; int f(void){ **pp = 1; return 0; }"#),
        ("W25", r#"const int ci; int f(void){ int *p = &ci; *p = 1; return 0; }"#),
    ];
    let host_expect: [(i32, bool, usize); 75] = [
        (1i32, false, 1usize), // W1 ← gnu23
        (1i32, false, 1usize), // W2 ← gnu23
        (1i32, false, 1usize), // W3 ← gnu23
        (1i32, false, 1usize), // W4 ← gnu23
        (1i32, false, 1usize), // W5 ← gnu23
        (1i32, false, 1usize), // W6 ← gnu23
        (1i32, false, 1usize), // W7 ← gnu23
        (1i32, false, 1usize), // W8 ← gnu23
        (1i32, false, 1usize), // W9 ← gnu23
        (0i32, true, 0usize),  // W10 ← gnu23
        (1i32, false, 1usize), // W11 ← gnu23
        (1i32, false, 1usize), // W12 ← gnu23
        (1i32, false, 1usize), // W13 ← gnu23
        (1i32, false, 1usize), // W14 ← gnu23
        (1i32, false, 1usize), // W15 ← gnu23
        (1i32, false, 1usize), // W16 ← gnu23
        (1i32, false, 1usize), // W17 ← gnu23
        (0i32, true, 0usize),  // W18 ← gnu23
        (0i32, true, 0usize),  // W19 ← gnu23
        (0i32, true, 0usize),  // W20 ← gnu23
        (0i32, true, 0usize),  // W21 ← gnu23
        (0i32, true, 0usize),  // W22 ← gnu23
        (0i32, true, 0usize),  // W23 ← gnu23
        (1i32, false, 1usize), // W24 ← gnu23
        (0i32, true, 0usize),  // W25 ← gnu23
        (1i32, false, 1usize), // W1 ← c11
        (1i32, false, 1usize), // W2 ← c11
        (1i32, false, 1usize), // W3 ← c11
        (1i32, false, 1usize), // W4 ← c11
        (1i32, false, 1usize), // W5 ← c11
        (1i32, false, 1usize), // W6 ← c11
        (1i32, false, 1usize), // W7 ← c11
        (1i32, false, 1usize), // W8 ← c11
        (1i32, false, 1usize), // W9 ← c11
        (0i32, true, 0usize),  // W10 ← c11
        (1i32, false, 1usize), // W11 ← c11
        (1i32, false, 1usize), // W12 ← c11
        (1i32, false, 1usize), // W13 ← c11
        (1i32, false, 1usize), // W14 ← c11
        (1i32, false, 1usize), // W15 ← c11
        (1i32, false, 1usize), // W16 ← c11
        (1i32, false, 1usize), // W17 ← c11
        (0i32, true, 0usize),  // W18 ← c11
        (0i32, true, 0usize),  // W19 ← c11
        (0i32, true, 0usize),  // W20 ← c11
        (0i32, true, 0usize),  // W21 ← c11
        (0i32, true, 0usize),  // W22 ← c11
        (0i32, true, 0usize),  // W23 ← c11
        (1i32, false, 1usize), // W24 ← c11
        (0i32, true, 0usize),  // W25 ← c11
        (1i32, false, 1usize), // W1 ← gnu89
        (1i32, false, 1usize), // W2 ← gnu89
        (1i32, false, 1usize), // W3 ← gnu89
        (1i32, false, 1usize), // W4 ← gnu89
        (1i32, false, 1usize), // W5 ← gnu89
        (1i32, false, 1usize), // W6 ← gnu89
        (1i32, false, 1usize), // W7 ← gnu89
        (1i32, false, 1usize), // W8 ← gnu89
        (1i32, false, 1usize), // W9 ← gnu89
        (0i32, true, 0usize),  // W10 ← gnu89
        (1i32, false, 1usize), // W11 ← gnu89
        (1i32, false, 1usize), // W12 ← gnu89
        (1i32, false, 1usize), // W13 ← gnu89
        (1i32, false, 1usize), // W14 ← gnu89
        (1i32, false, 1usize), // W15 ← gnu89
        (1i32, false, 1usize), // W16 ← gnu89
        (1i32, false, 1usize), // W17 ← gnu89
        (0i32, true, 0usize),  // W18 ← gnu89
        (0i32, true, 0usize),  // W19 ← gnu89
        (0i32, true, 0usize),  // W20 ← gnu89
        (0i32, true, 0usize),  // W21 ← gnu89
        (0i32, true, 0usize),  // W22 ← gnu89
        (0i32, true, 0usize),  // W23 ← gnu89
        (1i32, false, 1usize), // W24 ← gnu89
        (0i32, true, 0usize),  // W25 ← gnu89
    ];
    let residual_cells: [(&str, &str); 3] = [
        ("W25", "-std=gnu23"),
        ("W25", "-std=c11"),
        ("W25", "-std=gnu89"),
    ];
    let mut n = 0usize;
    let mut skipped = 0usize;
    for (di, std) in ["-std=gnu23", "-std=c11", "-std=gnu89"].iter().enumerate() {
        for (i, (tag, src)) in forms.iter().enumerate() {
            if residual_cells.contains(&(*tag, *std)) {
                skipped += 1;
                continue;
            }
            let (want_rc, want_obj, want_n) = host_expect[i + di * 25];
            let stem = format!("{tag}-{}", std.replace("-std=", ""));
            let csrc = tmp.join(format!("{stem}.c"));
            fs::write(&csrc, format!("{src}\n")).unwrap();
            let obj = tmp.join(format!("{stem}.o"));
            fs::remove_file(&obj).ok();
            let out = Command::new(dcc)
                .env("DCC_NO_PARALLEL", "1")
                .args(std.split(' '))
                .arg("-c")
                .arg(&csrc)
                .arg("-o")
                .arg(&obj)
                .output()
                .unwrap();
            let rc = out.status.code().unwrap_or(-1);
            let made = obj.exists() && obj.metadata().map(|m| m.len() > 0).unwrap_or(false);
            let text = String::from_utf8_lossy(&out.stderr).to_string()
                + &String::from_utf8_lossy(&out.stdout);
            let got = text.lines().filter(|l| l.starts_with("error[")).count();
            assert_eq!(
                (rc, made, got),
                (want_rc, want_obj, want_n),
                "{tag} {std} 源 {src}（修前本站 42 枚格子假收 + 落产物 ⇒ 期望全取自宿主）"
            );
            n += 1;
        }
    }
    assert_eq!((n, skipped), (72, 3), "腿一枚都不许空过");
    // 残面哨兵（钉住**当前的错**）：`W25` = 初始化丢掉 `const` 那一枚，宿主交 warning 而两侧都收 ⇒
    // 本站一句不交。那是 ⚪ `D989` 家的判据（不是「合不合」而是「合上时有没有提醒」）⇒ 修好时这里红着提醒搬组。
    for (std, tag, src) in [
        (
            "-std=gnu23",
            "W25",
            r#"const int ci; int f(void){ int *p = &ci; *p = 1; return 0; }"#,
        ),
        (
            "-std=c11",
            "W25",
            r#"const int ci; int f(void){ int *p = &ci; *p = 1; return 0; }"#,
        ),
        (
            "-std=gnu89",
            "W25",
            r#"const int ci; int f(void){ int *p = &ci; *p = 1; return 0; }"#,
        ),
    ] {
        let stem = format!("{tag}-{}", std.replace("-std=", ""));
        let csrc = tmp.join(format!("{}-res.c", stem));
        fs::write(&csrc, format!("{src}\n")).unwrap();
        let gobj = tmp.join(format!("{}-gcc.o", stem));
        let dobj = tmp.join(format!("{}-dcc.o", stem));
        fs::remove_file(&gobj).ok();
        fs::remove_file(&dobj).ok();
        let g = host_gcc_command()
            .args(std.split(' '))
            .args(["-c", "-o"])
            .arg(&gobj)
            .arg(&csrc)
            .output()
            .unwrap();
        let d = Command::new(dcc)
            .env("DCC_NO_PARALLEL", "1")
            .args(std.split(' '))
            .arg("-c")
            .arg(&csrc)
            .arg("-o")
            .arg(&dobj)
            .output()
            .unwrap();
        let gtext = String::from_utf8_lossy(&g.stderr).to_string();
        let dtext =
            String::from_utf8_lossy(&d.stderr).to_string() + &String::from_utf8_lossy(&d.stdout);
        let gw = gtext
            .lines()
            .filter(|l| l.contains("warning[") || l.contains(": warning:"))
            .count();
        let dw = dtext
            .lines()
            .filter(|l| l.contains("warning[") || l.contains(": warning:"))
            .count();
        assert!(
            g.status.success() && d.status.success() && gw > 0 && dw == 0,
            "{tag} {std}: 哨兵要求两侧都收而宿主交 warning、本站一句不交（源 {src}）"
        );
    }
}

#[test]
fn d912_the_body_of_a_switch_without_braces_is_one_statement() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn one(dcc: &str, tmp: &Path, tag: &str, src: &str, std: &str) -> (i32, bool, usize) {
        let csrc = tmp.join(format!("{tag}{std}.c"));
        let obj = tmp.join(format!("{tag}{std}.o"));
        fs::write(
            &csrc,
            format!(
                "{src}
"
            ),
        )
        .unwrap();
        let _ = fs::remove_file(&obj);
        let out = Command::new(dcc)
            .env("DCC_NO_PARALLEL", "1")
            .args([std, "-c"])
            .arg(&csrc)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("compile");
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + String::from_utf8_lossy(&out.stderr).as_ref();
        let nd = text
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        (
            out.status.code().unwrap_or(-1),
            fs::metadata(&obj).map(|m| m.len() > 0).unwrap_or(false),
            nd,
        )
    }

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d912");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let src_of = |tag: &str| -> &'static str {
        match tag {
                        "A11" => "typedef int T; int f(int n){ switch(n) T: case 1: return 1; default: return 0; }",
            "A15" => "int f(int n){ switch(n) L: case 1: L2: case 2: return n; return 0; }",
            "A23" => "int f(int n){ switch(n) L: case 1: goto L; return 0; }",
            "A12" => "typedef int T; int f(int n){ switch(n){ T: case 1: return 1; default: return 0; } }",
            "A13" => "int f(int n){ switch(n) case 1: return 1; default: return 0; }",
            "A14" => "int f(int n){ switch(n) L: ; return 0; }",
            "A18" => "int f(int n){ switch(n) L: return 1; return 0; }",
            "A20" => "int f(int n){ switch(n) { L: L2: case 1: return n; } return 0; }",
            "A24" => "int f(int n){ switch(n) { for(;;) { case 1: return 1; } } return 0; }",
            "A16" => "int f(int n){ switch(n) { do { case 1: return 1; } while(0); } return 0; }",
            "A17" => "int f(int n){ switch(n) if(n) case 1: return 1; return 0; }",
            "A19" => "int f(int n){ switch(n) { int i = 0; case 1: return i; } return 0; }",
            "A21" => "int f(int n){ switch(n) do { case 1: return 1; } while(0); return 0; }",
            "A22" => "int f(int n){ switch(n) { if(n){ case 1: return 1; } } return 0; }",
            "A25" => "void f(int*to,int*from,int n){ switch(n%8){ case 0: do{ *to++=*from++; case 7: *to++=*from++; } while(--n>0); } }",
            "A26" => "void f(int*to,int*from,int n){ switch(n%8){ do{ case 0: *to++=*from++; case 7: *to++=*from++; } while(--n>0); } }",
            _ => unreachable!("未登记的形"),
        }
    };
    // 正面 + 反面锚：逐枚钉**宿主**的 `rc`/产物/句数（九形 × 三档）。
    let host: [(&str, &str, i32, bool, usize); 27] = [
        ("A11", "-std=gnu23", 1i32, false, 1usize),
        ("A11", "-std=c11", 1i32, false, 1usize),
        ("A11", "-std=gnu89", 1i32, false, 1usize),
        ("A15", "-std=gnu23", 0i32, true, 0usize),
        ("A15", "-std=c11", 0i32, true, 0usize),
        ("A15", "-std=gnu89", 0i32, true, 0usize),
        ("A23", "-std=gnu23", 0i32, true, 0usize),
        ("A23", "-std=c11", 0i32, true, 0usize),
        ("A23", "-std=gnu89", 0i32, true, 0usize),
        ("A12", "-std=gnu23", 0i32, true, 0usize),
        ("A12", "-std=c11", 0i32, true, 0usize),
        ("A12", "-std=gnu89", 0i32, true, 0usize),
        ("A13", "-std=gnu23", 1i32, false, 1usize),
        ("A13", "-std=c11", 1i32, false, 1usize),
        ("A13", "-std=gnu89", 1i32, false, 1usize),
        ("A14", "-std=gnu23", 0i32, true, 0usize),
        ("A14", "-std=c11", 0i32, true, 0usize),
        ("A14", "-std=gnu89", 0i32, true, 0usize),
        ("A18", "-std=gnu23", 0i32, true, 0usize),
        ("A18", "-std=c11", 0i32, true, 0usize),
        ("A18", "-std=gnu89", 0i32, true, 0usize),
        ("A20", "-std=gnu23", 0i32, true, 0usize),
        ("A20", "-std=c11", 0i32, true, 0usize),
        ("A20", "-std=gnu89", 0i32, true, 0usize),
        ("A24", "-std=gnu23", 0i32, true, 0usize),
        ("A24", "-std=c11", 0i32, true, 0usize),
        ("A24", "-std=gnu89", 0i32, true, 0usize),
    ];
    for (tag, d, rc, obj, nd) in host.iter() {
        let got = one(dcc, &tmp, tag, src_of(tag), d);
        assert_eq!(
            got,
            (*rc, *obj, *nd),
            "{tag} {d}: 与宿主不齐
 src: {}",
            src_of(tag)
        );
    }
    // 残面哨兵（不并格）：⚪ `D991` ← A19；⚪ `D991` ← A22；🔴 `D992` ← A16；🔴 `D992` ← A17；🔴 `D992` ← A21；🔴 `D992` ← A25；🔴 `D992` ← A26。
    // 本站不收那些形 ⇒ 按**当前**读数钉住；谁动了就必须改钉留痕并重落机读尺。
    let resid: [(&str, &str, i32, bool, usize); 21] = [
        ("A16", "-std=gnu23", 1i32, false, 2usize), // 🔴 `D992`
        ("A16", "-std=c11", 1i32, false, 2usize),   // 🔴 `D992`
        ("A16", "-std=gnu89", 1i32, false, 2usize), // 🔴 `D992`
        ("A17", "-std=gnu23", 1i32, false, 1usize), // 🔴 `D992`
        ("A17", "-std=c11", 1i32, false, 1usize),   // 🔴 `D992`
        ("A17", "-std=gnu89", 1i32, false, 1usize), // 🔴 `D992`
        ("A19", "-std=gnu23", 0i32, true, 0usize),  // ⚪ `D991`
        ("A19", "-std=c11", 0i32, true, 0usize),    // ⚪ `D991`
        ("A19", "-std=gnu89", 0i32, true, 0usize),  // ⚪ `D991`
        ("A21", "-std=gnu23", 1i32, false, 1usize), // 🔴 `D992`
        ("A21", "-std=c11", 1i32, false, 1usize),   // 🔴 `D992`
        ("A21", "-std=gnu89", 1i32, false, 1usize), // 🔴 `D992`
        ("A22", "-std=gnu23", 0i32, true, 0usize),  // ⚪ `D991`
        ("A22", "-std=c11", 0i32, true, 0usize),    // ⚪ `D991`
        ("A22", "-std=gnu89", 0i32, true, 0usize),  // ⚪ `D991`
        ("A25", "-std=gnu23", 1i32, false, 2usize), // 🔴 `D992`
        ("A25", "-std=c11", 1i32, false, 2usize),   // 🔴 `D992`
        ("A25", "-std=gnu89", 1i32, false, 2usize), // 🔴 `D992`
        ("A26", "-std=gnu23", 1i32, false, 2usize), // 🔴 `D992`
        ("A26", "-std=c11", 1i32, false, 2usize),   // 🔴 `D992`
        ("A26", "-std=gnu89", 1i32, false, 2usize), // 🔴 `D992`
    ];
    for (tag, d, rc, obj, nd) in resid.iter() {
        let got = one(dcc, &tmp, tag, src_of(tag), d);
        assert_eq!(
            got,
            (*rc, *obj, *nd),
            "{tag} {d}: 残面哨兵动了（归 {} 那一户 ⇒ 改钉要留痕）",
            owner_of(tag)
        );
    }
    fn owner_of(tag: &str) -> &'static str {
        match tag {
            "A16" | "A21" | "A25" | "A26" | "A17" => "🔴 D992",
            _ => "⚪ D991",
        }
    }
    assert_eq!(host.len() + resid.len(), 16 * 3, "格子数不符 ⇒ 有格子没读数");
}

#[test]
fn d912_a_label_body_of_a_braceless_switch_runs_where_gcc_puts_it() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    // 🔴 `D912` 的跑值腿：`rc`/产物齐不等于值对 —— `R1` 那一形（`switch (n) L: return 1; return 0;`）
    // 落账前两侧都 `rc=0` 落产物，而本站把标签的体发成了**无条件执行** ⇒ 宿主退出码 0、本站 1
    // （`.work_tmp/st_d912/r_pre_gnu23.jsonl` vs `r_post_gnu23.jsonl`）。期望 = 宿主退出码。
    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d912-run");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let want: [(&str, &str, i32); 7] = [
        ("R1", "int f(int n){ switch(n) L: return 1; return 0; } int main(void){ return f(5); }", 0i32),
        ("R2", "int f(int n){ switch(n) L: ; return 7; } int main(void){ return f(3)==7?0:1; }", 0i32),
        ("R3", "int f(int n){ switch(n){ L: case 1: return 10+n; default: return 255; } } int main(void){ return (f(1)==11&&f(3)==255)?0:1; }", 0i32),
        ("R5", "int f(int n){ switch(n) L: case 1: return 11; return 22; } int main(void){ return (f(1)==11&&f(5)==22)?0:1; }", 0i32),
        ("R6", "int f(int n){ switch(n) L1: L2: case 2: return n*2; return 0; } int main(void){ return (f(2)==4&&f(3)==0)?0:1; }", 0i32),
        ("R7", "int f(int n){ switch(n) case 1: return 1; return 2; } int main(void){ return (f(1)==1&&f(5)==2)?0:1; }", 0i32),
        ("R9", "int main(void){ int s=0; switch(1){ L: case 1: s++; if(s<3) goto L; } return s==3?0:1; }", 0i32),
    ];
    for (tag, src, code) in want.iter() {
        let csrc = tmp.join(format!("{tag}.c"));
        let obj = tmp.join(format!("{tag}.o"));
        let bin = tmp.join(format!("{tag}.bin"));
        fs::write(
            &csrc,
            format!(
                "{src}
"
            ),
        )
        .unwrap();
        let _ = fs::remove_file(&bin);
        let c = Command::new(dcc)
            .env("DCC_NO_PARALLEL", "1")
            .args(["-std=gnu23", "-c"])
            .arg(&csrc)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("compile");
        let text = String::from_utf8_lossy(&c.stdout).to_string()
            + String::from_utf8_lossy(&c.stderr).as_ref();
        assert!(
            c.status.success(),
            "{tag}: 编译未过（本站过拒）
 src: {src}
{text}"
        );
        let link = Command::new("cc")
            .arg(&obj)
            .arg("-o")
            .arg(&bin)
            .output()
            .expect("link");
        assert!(link.status.success(), "{tag}: 链接失败");
        let run = Command::new(&bin).output().expect("run");
        for f in [&csrc, &obj, &bin] {
            let _ = fs::remove_file(f);
        }
        assert_eq!(
            run.status.code().unwrap_or(-1),
            *code,
            "{tag}: 跑值与宿主不齐（静默错值）
 src: {src}"
        );
    }
}

#[test]
fn d817_block_scope_storage_class_on_functions_matches_gcc() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn one(dcc: &str, tmp: &Path, tag: &str, src: &str, std: &str) -> (i32, bool, usize) {
        let csrc = tmp.join(format!("{tag}{std}.c"));
        let obj = tmp.join(format!("{tag}{std}.o"));
        fs::write(
            &csrc,
            format!(
                "{src}
"
            ),
        )
        .unwrap();
        let _ = fs::remove_file(&obj);
        let out = Command::new(dcc)
            .env("DCC_NO_PARALLEL", "1")
            .args([std, "-c"])
            .arg(&csrc)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("compile");
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + String::from_utf8_lossy(&out.stderr).as_ref();
        let nd = text
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        (
            out.status.code().unwrap_or(-1),
            fs::metadata(&obj).map(|m| m.len() > 0).unwrap_or(false),
            nd,
        )
    }

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d817");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let src_of = |tag: &str| -> &'static str {
        match tag {
            "F3" => "void g(void){ auto void f(void); }",
            "F9" => "void g(void){ register void f(void){} }",
            "H1" => "void g(void){ { auto void f(void); } }",
            "H2" => "void g(void){ auto void f(void); f(); }",
            "H4" => "void g(void){ auto void f(void); { void f(void){} } }",
            "H5" => "void g(void){ auto inline void f(void); }",
            "H6" => "void g(void){ auto void f(void); auto void h(void); }",
            "H7" => "void g(void){ auto void f(void); static void q(void); }",
            "H10" => "void g(void){ auto void f(void); } void f(void){}",
            "H12" => "void g(void){ auto void f(void); static void f(void); }",
            "H13" => "static void g(void){ auto void f(void); }",
            "H14" => "void g(void){ auto void f(void); } void h(void){ auto void f(void); }",
            "F1" => "void g(void){ static void f(void); }",
            "F2" => "void g(void){ register void f(void); }",
            "F4" => "void g(void){ extern void f(void); }",
            "F5" => "void g(void){ inline void f(void); }",
            "F6" => "void g(void){ static inline void f(void); }",
            "F7" => "void g(void){ _Thread_local void f(void); }",
            "F8" => "void g(void){ static void f(void){} f(); }",
            "F10" => "typedef int T; void g(void){ static T f(void); }",
            "F11" => "void g(void){ static int x; (void)x; void f(void); f(); }",
            "F12" => "void g(void){ auto void f(void){} }",
            "F13" => "int g(void){ static int f(void){return 1;} return f(); }",
            "F17" => "void g(void){ auto void f(void); void f(void){} }",
            "F18" => "void g(void){ static void f(void); static void f(void){} }",
            "F21" => "register void f(void){}",
            "F22" => "void g(void){ static void f(void){} static void f(void); }",
            "F23" => "void g(void){ auto void f(void){ return; } f(); }",
            "H3" => "auto void f(void);",
            "H8" => "void g(void){ register int r; (void)r; }",
            "H9" => "void g(void){ auto void f(void){} f(); }",
            "F14" => "void g(void){ auto f(void); }",
            "F15" => "void g(void){ auto f(void){ return 1; } (void)f(); }",
            "F16" => "void g(void){ register f(void){ return 1; } }",
            "F19" => "int g(void){ auto f(void){ return 3; } return f(); }",
            "F20" => "void g(void){ extern void f(void); static void f(void){} }",
            "H11" => "int g(void){ register f(void){ return 1; } return 0; }",
            _ => unreachable!("未登记的形"),
        }
    };
    // 正面 + 反面锚：逐枚钉**宿主**的 `rc`/产物/句数（三十一形 × 三档）。
    let host: [(&str, &str, i32, bool, usize); 93] = [
        ("F3", "-std=gnu23", 1i32, false, 1usize),
        ("F3", "-std=c11", 1i32, false, 1usize),
        ("F3", "-std=gnu89", 1i32, false, 1usize),
        ("F9", "-std=gnu23", 1i32, false, 1usize),
        ("F9", "-std=c11", 1i32, false, 1usize),
        ("F9", "-std=gnu89", 1i32, false, 1usize),
        ("H1", "-std=gnu23", 1i32, false, 1usize),
        ("H1", "-std=c11", 1i32, false, 1usize),
        ("H1", "-std=gnu89", 1i32, false, 1usize),
        ("H2", "-std=gnu23", 1i32, false, 1usize),
        ("H2", "-std=c11", 1i32, false, 1usize),
        ("H2", "-std=gnu89", 1i32, false, 1usize),
        ("H4", "-std=gnu23", 1i32, false, 1usize),
        ("H4", "-std=c11", 1i32, false, 1usize),
        ("H4", "-std=gnu89", 1i32, false, 1usize),
        ("H5", "-std=gnu23", 1i32, false, 1usize),
        ("H5", "-std=c11", 1i32, false, 1usize),
        ("H5", "-std=gnu89", 1i32, false, 1usize),
        ("H6", "-std=gnu23", 1i32, false, 2usize),
        ("H6", "-std=c11", 1i32, false, 2usize),
        ("H6", "-std=gnu89", 1i32, false, 2usize),
        ("H7", "-std=gnu23", 1i32, false, 2usize),
        ("H7", "-std=c11", 1i32, false, 2usize),
        ("H7", "-std=gnu89", 1i32, false, 2usize),
        ("H10", "-std=gnu23", 1i32, false, 1usize),
        ("H10", "-std=c11", 1i32, false, 1usize),
        ("H10", "-std=gnu89", 1i32, false, 1usize),
        ("H12", "-std=gnu23", 1i32, false, 2usize),
        ("H12", "-std=c11", 1i32, false, 2usize),
        ("H12", "-std=gnu89", 1i32, false, 2usize),
        ("H13", "-std=gnu23", 1i32, false, 1usize),
        ("H13", "-std=c11", 1i32, false, 1usize),
        ("H13", "-std=gnu89", 1i32, false, 1usize),
        ("H14", "-std=gnu23", 1i32, false, 2usize),
        ("H14", "-std=c11", 1i32, false, 2usize),
        ("H14", "-std=gnu89", 1i32, false, 2usize),
        ("F1", "-std=gnu23", 1i32, false, 1usize),
        ("F1", "-std=c11", 1i32, false, 1usize),
        ("F1", "-std=gnu89", 1i32, false, 1usize),
        ("F2", "-std=gnu23", 1i32, false, 1usize),
        ("F2", "-std=c11", 1i32, false, 1usize),
        ("F2", "-std=gnu89", 1i32, false, 1usize),
        ("F4", "-std=gnu23", 0i32, true, 0usize),
        ("F4", "-std=c11", 0i32, true, 0usize),
        ("F4", "-std=gnu89", 0i32, true, 0usize),
        ("F5", "-std=gnu23", 0i32, true, 0usize),
        ("F5", "-std=c11", 0i32, true, 0usize),
        ("F5", "-std=gnu89", 0i32, true, 0usize),
        ("F6", "-std=gnu23", 1i32, false, 1usize),
        ("F6", "-std=c11", 1i32, false, 1usize),
        ("F6", "-std=gnu89", 1i32, false, 1usize),
        ("F7", "-std=gnu23", 1i32, false, 1usize),
        ("F7", "-std=c11", 1i32, false, 1usize),
        ("F7", "-std=gnu89", 1i32, false, 1usize),
        ("F8", "-std=gnu23", 1i32, false, 1usize),
        ("F8", "-std=c11", 1i32, false, 1usize),
        ("F8", "-std=gnu89", 1i32, false, 1usize),
        ("F10", "-std=gnu23", 1i32, false, 1usize),
        ("F10", "-std=c11", 1i32, false, 1usize),
        ("F10", "-std=gnu89", 1i32, false, 1usize),
        ("F11", "-std=gnu23", 0i32, true, 0usize),
        ("F11", "-std=c11", 0i32, true, 0usize),
        ("F11", "-std=gnu89", 0i32, true, 0usize),
        ("F12", "-std=gnu23", 0i32, true, 0usize),
        ("F12", "-std=c11", 0i32, true, 0usize),
        ("F12", "-std=gnu89", 0i32, true, 0usize),
        ("F13", "-std=gnu23", 1i32, false, 1usize),
        ("F13", "-std=c11", 1i32, false, 1usize),
        ("F13", "-std=gnu89", 1i32, false, 1usize),
        ("F17", "-std=gnu23", 0i32, true, 0usize),
        ("F17", "-std=c11", 0i32, true, 0usize),
        ("F17", "-std=gnu89", 0i32, true, 0usize),
        ("F18", "-std=gnu23", 1i32, false, 2usize),
        ("F18", "-std=c11", 1i32, false, 2usize),
        ("F18", "-std=gnu89", 1i32, false, 2usize),
        ("F21", "-std=gnu23", 1i32, false, 1usize),
        ("F21", "-std=c11", 1i32, false, 1usize),
        ("F21", "-std=gnu89", 1i32, false, 1usize),
        ("F22", "-std=gnu23", 1i32, false, 2usize),
        ("F22", "-std=c11", 1i32, false, 2usize),
        ("F22", "-std=gnu89", 1i32, false, 2usize),
        ("F23", "-std=gnu23", 0i32, true, 0usize),
        ("F23", "-std=c11", 0i32, true, 0usize),
        ("F23", "-std=gnu89", 0i32, true, 0usize),
        ("H3", "-std=gnu23", 1i32, false, 1usize),
        ("H3", "-std=c11", 1i32, false, 1usize),
        ("H3", "-std=gnu89", 1i32, false, 1usize),
        ("H8", "-std=gnu23", 0i32, true, 0usize),
        ("H8", "-std=c11", 0i32, true, 0usize),
        ("H8", "-std=gnu89", 0i32, true, 0usize),
        ("H9", "-std=gnu23", 0i32, true, 0usize),
        ("H9", "-std=c11", 0i32, true, 0usize),
        ("H9", "-std=gnu89", 0i32, true, 0usize),
    ];
    for (tag, d, rc, obj, nd) in host.iter() {
        let got = one(dcc, &tmp, tag, src_of(tag), d);
        assert_eq!(got, (*rc, *obj, *nd), "{tag} {d}: 与宿主不齐\n src: {}", src_of(tag));
    }
    // 残面哨兵（不并格）：⚪ `D840` ← F16；⚪ `D840` ← H11；⚪ `D993` ← F14；⚪ `D993` ← F15；⚪ `D993` ← F19；⚪ `D994` ← F20。
    // 本站不收那些形 ⇒ 按**当前**读数钉住；谁动了就必须改钉留痕并重落机读尺。
    let resid: [(&str, &str, i32, bool, usize); 18] = [
        ("F14", "-std=gnu23", 1i32, false, 1usize), // ⚪ `D993`
        ("F14", "-std=c11", 1i32, false, 2usize),   // ⚪ `D993`
        ("F14", "-std=gnu89", 1i32, false, 1usize), // ⚪ `D993`
        ("F15", "-std=gnu23", 1i32, false, 5usize), // ⚪ `D993`
        // 改钉留痕（复原这枚哨兵时按现量重钉）：⚪ `D993` 的恢复位把 `F15`·`c11` 从 3 句推到 4 句，
        // 读数出处 `.work_tmp/st_d863/nb_*.jsonl`（在册那句「一枚授权平移」同一格）。
        ("F15", "-std=c11", 1i32, false, 4usize), // ⚪ `D993`
        ("F15", "-std=gnu89", 0i32, true, 0usize), // ⚪ `D993`
        ("F16", "-std=gnu23", 1i32, false, 2usize), // ⚪ `D840`
        ("F16", "-std=c11", 1i32, false, 2usize), // ⚪ `D840`
        ("F16", "-std=gnu89", 1i32, false, 1usize), // ⚪ `D840`
        ("F19", "-std=gnu23", 1i32, false, 4usize), // ⚪ `D993`
        ("F19", "-std=c11", 1i32, false, 3usize), // ⚪ `D993`
        ("F19", "-std=gnu89", 0i32, true, 0usize), // ⚪ `D993`
        ("F20", "-std=gnu23", 1i32, false, 1usize), // ⚪ `D994`
        ("F20", "-std=c11", 1i32, false, 1usize), // ⚪ `D994`
        ("F20", "-std=gnu89", 1i32, false, 1usize), // ⚪ `D994`
        ("H11", "-std=gnu23", 1i32, false, 2usize), // ⚪ `D840`
        ("H11", "-std=c11", 1i32, false, 2usize), // ⚪ `D840`
        ("H11", "-std=gnu89", 1i32, false, 1usize), // ⚪ `D840`
    ];
    for (tag, d, rc, obj, nd) in resid.iter() {
        let got = one(dcc, &tmp, tag, src_of(tag), d);
        assert_eq!(
            got,
            (*rc, *obj, *nd),
            "{tag} {d}: 残面哨兵动了（归 {} 那一户 ⇒ 改钉要留痕）",
            owner_of(tag)
        );
    }
    fn owner_of(tag: &str) -> &'static str {
        match tag {
            "F14" | "F15" | "F19" => "⚪ D993",
            "F16" | "H11" => "⚪ D840",
            _ => "⚪ D994",
        }
    }
    assert_eq!(host.len() + resid.len(), 37 * 3, "格子数不符 ⇒ 有格子没读数");
}

#[test]
fn d817_a_nested_function_at_block_scope_runs_with_gccs_value() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    // 🔴 `D817` 的跑值腿：`rc`/产物齐不等于值对 —— 六枚真程序真编真链真跑，比 `main` 的退出码
    // （`.work_tmp/st_d817/r_*.jsonl`，三档各量一次）。期望 = 宿主退出码。
    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d817-run");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let want: [(&str, &str, &str, i32); 18] = [
        ("R1", "-std=gnu23", "int main(void){ auto void f(void){} f(); return 3; }", 3i32),
        ("R1", "-std=c11", "int main(void){ auto void f(void){} f(); return 3; }", 3i32),
        ("R1", "-std=gnu89", "int main(void){ auto void f(void){} f(); return 3; }", 3i32),
        (
            "R2",
            "-std=gnu23",
            "int main(void){ int x = 0; auto void f(void){ x = 5; } f(); return x; }",
            5i32,
        ),
        (
            "R2",
            "-std=c11",
            "int main(void){ int x = 0; auto void f(void){ x = 5; } f(); return x; }",
            5i32,
        ),
        (
            "R2",
            "-std=gnu89",
            "int main(void){ int x = 0; auto void f(void){ x = 5; } f(); return x; }",
            5i32,
        ),
        (
            "R3",
            "-std=gnu23",
            "int main(void){ { auto void g(void){} g(); } return 2; }",
            2i32,
        ),
        (
            "R3",
            "-std=c11",
            "int main(void){ { auto void g(void){} g(); } return 2; }",
            2i32,
        ),
        (
            "R3",
            "-std=gnu89",
            "int main(void){ { auto void g(void){} g(); } return 2; }",
            2i32,
        ),
        ("R4", "-std=gnu23", "int main(void){ register int r = 4; return r; }", 4i32),
        ("R4", "-std=c11", "int main(void){ register int r = 4; return r; }", 4i32),
        ("R4", "-std=gnu89", "int main(void){ register int r = 4; return r; }", 4i32),
        (
            "R5",
            "-std=gnu23",
            "int main(void){ void f(void); f(); return 1; } void f(void){}",
            1i32,
        ),
        (
            "R5",
            "-std=c11",
            "int main(void){ void f(void); f(); return 1; } void f(void){}",
            1i32,
        ),
        (
            "R5",
            "-std=gnu89",
            "int main(void){ void f(void); f(); return 1; } void f(void){}",
            1i32,
        ),
        (
            "R6",
            "-std=gnu23",
            "int main(void){ auto void f(void){} f(); f(); return 6; }",
            6i32,
        ),
        (
            "R6",
            "-std=c11",
            "int main(void){ auto void f(void){} f(); f(); return 6; }",
            6i32,
        ),
        (
            "R6",
            "-std=gnu89",
            "int main(void){ auto void f(void){} f(); f(); return 6; }",
            6i32,
        ),
    ];
    for (tag, std, src, code) in want.iter() {
        let csrc = tmp.join(format!("{tag}.c"));
        let obj = tmp.join(format!("{tag}.o"));
        let bin = tmp.join(format!("{tag}.bin"));
        fs::write(
            &csrc,
            format!(
                "{src}
"
            ),
        )
        .unwrap();
        let _ = fs::remove_file(&bin);
        let c = Command::new(dcc)
            .env("DCC_NO_PARALLEL", "1")
            .args([std, "-c"])
            .arg(&csrc)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("compile");
        let text = String::from_utf8_lossy(&c.stdout).to_string()
            + String::from_utf8_lossy(&c.stderr).as_ref();
        assert!(c.status.success(), "{tag} {std}: 编译未过（本站过拒）\n src: {src}\n{text}");
        let link = Command::new("cc")
            .arg(&obj)
            .arg("-o")
            .arg(&bin)
            .output()
            .expect("link");
        assert!(link.status.success(), "{tag} {std}: 链接失败");
        let run = Command::new(&bin).output().expect("run");
        for f in [&csrc, &obj, &bin] {
            let _ = fs::remove_file(f);
        }
        assert_eq!(
            run.status.code().unwrap_or(-1),
            *code,
            "{tag} {std}: 跑值与宿主不齐（静默错值）\n src: {src}"
        );
    }
}

#[test]
fn d990_writing_a_const_member_matches_gcc_two_tiers_of_quoting() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn one(dcc: &str, tmp: &Path, tag: &str, src: &str, std: &str) -> (i32, bool, usize) {
        let csrc = tmp.join(format!("{tag}{std}.c"));
        let obj = tmp.join(format!("{tag}{std}.o"));
        fs::write(
            &csrc,
            format!(
                "{src}
"
            ),
        )
        .unwrap();
        let _ = fs::remove_file(&obj);
        let out = Command::new(dcc)
            .env("DCC_NO_PARALLEL", "1")
            .args([std, "-c"])
            .arg(&csrc)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("compile");
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + String::from_utf8_lossy(&out.stderr).as_ref();
        let nd = text
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        (
            out.status.code().unwrap_or(-1),
            fs::metadata(&obj).map(|m| m.len() > 0).unwrap_or(false),
            nd,
        )
    }

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d990");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let src_of = |tag: &str| -> &'static str {
        match tag {
                        "M1" => "struct S { const int m; }; struct S s; int f(void){ s.m = 1; return 0; }",
            "M3" => "struct S { const int m; }; struct S s; int f(void){ s.m++; return 0; }",
            "M4" => "struct S { const int m; }; struct S s; int f(void){ s.m += 1; return 0; }",
            "B2" => "struct S { const int m; }; struct S s; int f(void){ s.m = 1; return 0; }",
            "N1" => "struct S { const int m; }; struct S s; int f(void){ s.m--; return 0; }",
            "N2" => "struct S { const int m; }; struct S s; int f(void){ struct S *p = &s; p->m = 1; return 0; }",
            "N3" => "struct S { const int m; }; void f(struct S s){ s.m = 1; }",
            "P2" => "union U { const int m; }; union U u; int f(void){ u.m = 1; return 0; }",
            "P7" => "struct S { const int a[2]; }; struct S s; int f(void){ s.a[0] = 1; return 0; }",
            "M2" => "struct S { int ci:1; }; const struct S x; int f(void){ x.ci = 1; return 0; }",
            "P1" => "struct S { const int m; }; const struct S *p; int f(void){ p->m = 1; return 0; }",
            "P4" => "struct S { const int m; }; struct S s; int f(void){ const int *q = &s.m; *q = 1; return 0; }",
            "N6" => "struct S { const int m; }; int f(void){ struct S s; const struct S *cp = &s; return cp->m; }",
            "P3" => "struct S { const char *m; }; struct S s; int f(void){ s.m = 0; return 0; }",
            "P5" => "struct S { volatile int m; }; struct S s; int f(void){ s.m = 1; return 0; }",
            "N4" => "struct T { struct S { const int m; } s; }; struct T t; int f(void){ t.s.m = 1; return 0; }",
            "P8" => "struct S { const int m; } s; int f(void){ s.m = 1; return 0; }",
            "B1" => "struct S { const int ci : 1; }; struct S s; int f(void){ s.ci = 1; return 0; }",
            "B3" => "struct S { const int ci : 1; }; struct S s; int f(void){ s.ci++; return 0; }",
            "P6" => "struct S { const int ci : 1; }; struct S s; int f(void){ s.ci += 1; return 0; }",
            "N5" => "struct S { const int m; }; struct S s = { 1 }; int f(void){ s = (struct S){0}; return s.m; }",
            _ => unreachable!("未登记的形"),
        }
    };
    fn owner_of(tag: &str) -> &'static str {
        match tag {
            "N4" | "P8" => "🔴 D996",
            "N5" => "🔴 D997",
            "B1" | "B3" | "P6" => "⚪ D998",
            _ => "?",
        }
    }
    // 正面 + 反面锚：逐枚钉**宿主**的 `rc`/产物/句数（十四形 × 三档）。
    // 改钉留痕（复原这条腿时按现量重落）：`N5`「`struct S { const int m; }; … s = (struct S){0};`」
    // 原是 🔴 `D997` 的残面哨兵（本站假收 `rc=0` 落产物）；🔴 `D997` 收口后本站三档都交宿主那一句
    // «assignment of read-only variable ‘s’» 且不落产物（`gcc -std=gnu23/c11/gnu89` 逐枚 `rc=1` 同句）
    // ⇒ 三枚格子从残面搬进正面宿主表。
    let host: [(&str, &str, i32, bool, usize); 48] = [
        ("M1", "-std=gnu23", 1i32, false, 1usize),
        ("M1", "-std=c11", 1i32, false, 1usize),
        ("M1", "-std=gnu89", 1i32, false, 1usize),
        ("M3", "-std=gnu23", 1i32, false, 1usize),
        ("M3", "-std=c11", 1i32, false, 1usize),
        ("M3", "-std=gnu89", 1i32, false, 1usize),
        ("M4", "-std=gnu23", 1i32, false, 1usize),
        ("M4", "-std=c11", 1i32, false, 1usize),
        ("M4", "-std=gnu89", 1i32, false, 1usize),
        ("B2", "-std=gnu23", 1i32, false, 1usize),
        ("B2", "-std=c11", 1i32, false, 1usize),
        ("B2", "-std=gnu89", 1i32, false, 1usize),
        ("N1", "-std=gnu23", 1i32, false, 1usize),
        ("N1", "-std=c11", 1i32, false, 1usize),
        ("N1", "-std=gnu89", 1i32, false, 1usize),
        ("N2", "-std=gnu23", 1i32, false, 1usize),
        ("N2", "-std=c11", 1i32, false, 1usize),
        ("N2", "-std=gnu89", 1i32, false, 1usize),
        ("N3", "-std=gnu23", 1i32, false, 1usize),
        ("N3", "-std=c11", 1i32, false, 1usize),
        ("N3", "-std=gnu89", 1i32, false, 1usize),
        ("P2", "-std=gnu23", 1i32, false, 1usize),
        ("P2", "-std=c11", 1i32, false, 1usize),
        ("P2", "-std=gnu89", 1i32, false, 1usize),
        ("P7", "-std=gnu23", 1i32, false, 1usize),
        ("P7", "-std=c11", 1i32, false, 1usize),
        ("P7", "-std=gnu89", 1i32, false, 1usize),
        ("M2", "-std=gnu23", 1i32, false, 1usize),
        ("M2", "-std=c11", 1i32, false, 1usize),
        ("M2", "-std=gnu89", 1i32, false, 1usize),
        ("P1", "-std=gnu23", 1i32, false, 1usize),
        ("P1", "-std=c11", 1i32, false, 1usize),
        ("P1", "-std=gnu89", 1i32, false, 1usize),
        ("P4", "-std=gnu23", 1i32, false, 1usize),
        ("P4", "-std=c11", 1i32, false, 1usize),
        ("P4", "-std=gnu89", 1i32, false, 1usize),
        ("N6", "-std=gnu23", 0i32, true, 0usize),
        ("N6", "-std=c11", 0i32, true, 0usize),
        ("N6", "-std=gnu89", 0i32, true, 0usize),
        ("P3", "-std=gnu23", 0i32, true, 0usize),
        ("P3", "-std=c11", 0i32, true, 0usize),
        ("P3", "-std=gnu89", 0i32, true, 0usize),
        ("P5", "-std=gnu23", 0i32, true, 0usize),
        ("P5", "-std=c11", 0i32, true, 0usize),
        ("P5", "-std=gnu89", 0i32, true, 0usize),
        ("N5", "-std=gnu23", 1i32, false, 1usize),
        ("N5", "-std=c11", 1i32, false, 1usize),
        ("N5", "-std=gnu89", 1i32, false, 1usize),
    ];
    for (tag, d, rc, obj, nd) in host.iter() {
        let got = one(dcc, &tmp, tag, src_of(tag), d);
        assert_eq!(got, (*rc, *obj, *nd), "{tag} {d}: 与宿主不齐\n src: {}", src_of(tag));
    }
    // 残面哨兵（不并格）：⚪ `D998` ← B1；⚪ `D998` ← B3；⚪ `D998` ← P6；🔴 `D996` ← N4；🔴 `D996` ← P8。
    let resid: [(&str, &str, i32, bool, usize); 15] = [
        ("N4", "-std=gnu23", 1i32, false, 1usize), // 🔴 `D996`
        ("N4", "-std=c11", 1i32, false, 1usize),   // 🔴 `D996`
        ("N4", "-std=gnu89", 1i32, false, 1usize), // 🔴 `D996`
        ("P8", "-std=gnu23", 1i32, false, 1usize), // 🔴 `D996`
        ("P8", "-std=c11", 1i32, false, 1usize),   // 🔴 `D996`
        ("P8", "-std=gnu89", 1i32, false, 1usize), // 🔴 `D996`
        ("B1", "-std=gnu23", 0i32, true, 0usize),  // ⚪ `D998`
        ("B1", "-std=c11", 0i32, true, 0usize),    // ⚪ `D998`
        ("B1", "-std=gnu89", 0i32, true, 0usize),  // ⚪ `D998`
        ("B3", "-std=gnu23", 0i32, true, 0usize),  // ⚪ `D998`
        ("B3", "-std=c11", 0i32, true, 0usize),    // ⚪ `D998`
        ("B3", "-std=gnu89", 0i32, true, 0usize),  // ⚪ `D998`
        ("P6", "-std=gnu23", 0i32, true, 0usize),  // ⚪ `D998`
        ("P6", "-std=c11", 0i32, true, 0usize),    // ⚪ `D998`
        ("P6", "-std=gnu89", 0i32, true, 0usize),  // ⚪ `D998`
    ];
    for (tag, d, rc, obj, nd) in resid.iter() {
        let got = one(dcc, &tmp, tag, src_of(tag), d);
        assert_eq!(
            got,
            (*rc, *obj, *nd),
            "{tag} {d}: 残面哨兵动了（归 {} 那一户 ⇒ 改钉要留痕）",
            owner_of(tag)
        );
    }
    assert_eq!(host.len() + resid.len(), 21 * 3, "格子数不符 ⇒ 有格子没读数");
}

#[test]
fn d1009_star_array_parameters_match_gcc() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn one1009(dcc: &str, tmp: &Path, tag: &str, src: &str, std: &str) -> (i32, bool, usize) {
        let csrc = tmp.join(format!("{tag}{std}.c"));
        let obj = tmp.join(format!("{tag}{std}.o"));
        fs::write(&csrc, format!("{src}\n")).unwrap();
        let _ = fs::remove_file(&obj);
        let out = Command::new(dcc)
            .env("DCC_NO_PARALLEL", "1")
            .args([std, "-c"])
            .arg(&csrc)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("compile");
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + String::from_utf8_lossy(&out.stderr).as_ref();
        let nd = text
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        (
            out.status.code().unwrap_or(-1),
            fs::metadata(&obj).map(|m| m.len() > 0).unwrap_or(false),
            nd,
        )
    }

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d1009");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    fn src_of(tag: &str) -> &'static str {
        match tag {
            "U1" => "void f(int p[*][3]);",
            "U2" => "void f(int p[*]);",
            "U3" => "void f(int p[*], int q[*]);",
            "U4" => "void f(int n, int p[n][*]);",
            "U5" => "void f(int p[3][*]);",
            "U6" => "typedef int A[*];",
            "U7" => "int (*q)[*];",
            "U8" => "int a[*];",
            "U9" => "int f(void){ int a[*]; return 0; }",
            "U10" => "void f(int p[static *]);",
            "U11" => "void f(int p[const *]);",
            "U12" => "struct S { int m[*]; };",
            "U13" => "void g(int p[*]); void g(int *p) { (void)p; }",
            "U14" => "void f(int p[*]); int main(void){ int a[4]; f(a); return 0; }",
            "U15" => "void f3(int p[*][3]); int h(void){ int a[2][3]; f3(a); return 0; }",
            "U16" => {
                "void f(int p[]); void q(int p[*]); int r(void){ int a[4]; f(a); q(a); return 0; }"
            },
            "U17" => "void f(int p[*]) { p[0] = 1; }",
            "U18" => "void f(int n, int p[*]) { for (int i = 0; i < n; i++) p[i] = 0; }",
            "U19" => "void f(int p[*]) {} void g(void){ int a[4]; f(a); }",
            "U20" => "void f(int (*)[*]);",
            "U21" => "void f(int p[static][3]);",
            "U22" => "void f(int p[*], int q[3]);",
            "U23" => "int sizeof_int_star(void){ return sizeof (int [*]); }",
            _ => unreachable!(),
        }
    }

    // 宿主真值逐枚（`host_measure.py` × 四档 ⇒ `u_host_*.jsonl`）；差文那一族另立哨兵
    let host: [(&str, &str, i32, bool, usize); 88] = [
        ("U1", "-std=gnu23", 0i32, true, 0usize),
        ("U1", "-std=c11", 0i32, true, 0usize),
        ("U1", "-std=c99", 0i32, true, 0usize),
        ("U1", "-std=gnu89", 0i32, true, 0usize),
        ("U2", "-std=gnu23", 0i32, true, 0usize),
        ("U2", "-std=c11", 0i32, true, 0usize),
        ("U2", "-std=c99", 0i32, true, 0usize),
        ("U2", "-std=gnu89", 0i32, true, 0usize),
        ("U3", "-std=gnu23", 0i32, true, 0usize),
        ("U3", "-std=c11", 0i32, true, 0usize),
        ("U3", "-std=c99", 0i32, true, 0usize),
        ("U3", "-std=gnu89", 0i32, true, 0usize),
        ("U4", "-std=gnu23", 0i32, true, 0usize),
        ("U4", "-std=c11", 0i32, true, 0usize),
        ("U4", "-std=c99", 0i32, true, 0usize),
        ("U4", "-std=gnu89", 0i32, true, 0usize),
        ("U5", "-std=gnu23", 0i32, true, 0usize),
        ("U5", "-std=c11", 0i32, true, 0usize),
        ("U5", "-std=c99", 0i32, true, 0usize),
        ("U5", "-std=gnu89", 0i32, true, 0usize),
        ("U6", "-std=gnu23", 1i32, false, 1usize),
        ("U6", "-std=c11", 1i32, false, 1usize),
        ("U6", "-std=c99", 1i32, false, 1usize),
        ("U6", "-std=gnu89", 1i32, false, 1usize),
        ("U7", "-std=gnu23", 1i32, false, 1usize),
        ("U7", "-std=c11", 1i32, false, 1usize),
        ("U7", "-std=c99", 1i32, false, 1usize),
        ("U7", "-std=gnu89", 1i32, false, 1usize),
        ("U8", "-std=gnu23", 1i32, false, 1usize),
        ("U8", "-std=c11", 1i32, false, 1usize),
        ("U8", "-std=c99", 1i32, false, 1usize),
        ("U8", "-std=gnu89", 1i32, false, 1usize),
        ("U9", "-std=gnu23", 1i32, false, 1usize),
        ("U9", "-std=c11", 1i32, false, 1usize),
        ("U9", "-std=c99", 1i32, false, 1usize),
        ("U9", "-std=gnu89", 1i32, false, 1usize),
        ("U10", "-std=gnu23", 1i32, false, 1usize),
        ("U10", "-std=c11", 1i32, false, 1usize),
        ("U10", "-std=c99", 1i32, false, 1usize),
        ("U10", "-std=gnu89", 1i32, false, 1usize),
        ("U11", "-std=gnu23", 0i32, true, 0usize),
        ("U11", "-std=c11", 0i32, true, 0usize),
        ("U11", "-std=c99", 0i32, true, 0usize),
        ("U11", "-std=gnu89", 0i32, true, 0usize),
        ("U13", "-std=gnu23", 0i32, true, 0usize),
        ("U13", "-std=c11", 0i32, true, 0usize),
        ("U13", "-std=c99", 0i32, true, 0usize),
        ("U13", "-std=gnu89", 0i32, true, 0usize),
        ("U14", "-std=gnu23", 0i32, true, 0usize),
        ("U14", "-std=c11", 0i32, true, 0usize),
        ("U14", "-std=c99", 0i32, true, 0usize),
        ("U14", "-std=gnu89", 0i32, true, 0usize),
        ("U15", "-std=gnu23", 0i32, true, 0usize),
        ("U15", "-std=c11", 0i32, true, 0usize),
        ("U15", "-std=c99", 0i32, true, 0usize),
        ("U15", "-std=gnu89", 0i32, true, 0usize),
        ("U16", "-std=gnu23", 0i32, true, 0usize),
        ("U16", "-std=c11", 0i32, true, 0usize),
        ("U16", "-std=c99", 0i32, true, 0usize),
        ("U16", "-std=gnu89", 0i32, true, 0usize),
        ("U17", "-std=gnu23", 1i32, false, 1usize),
        ("U17", "-std=c11", 1i32, false, 1usize),
        ("U17", "-std=c99", 1i32, false, 1usize),
        ("U17", "-std=gnu89", 1i32, false, 1usize),
        ("U18", "-std=gnu23", 1i32, false, 1usize),
        ("U18", "-std=c11", 1i32, false, 1usize),
        ("U18", "-std=c99", 1i32, false, 1usize),
        ("U18", "-std=gnu89", 1i32, false, 2usize),
        ("U19", "-std=gnu23", 1i32, false, 1usize),
        ("U19", "-std=c11", 1i32, false, 1usize),
        ("U19", "-std=c99", 1i32, false, 1usize),
        ("U19", "-std=gnu89", 1i32, false, 1usize),
        ("U20", "-std=gnu23", 0i32, true, 0usize),
        ("U20", "-std=c11", 0i32, true, 0usize),
        ("U20", "-std=c99", 0i32, true, 0usize),
        ("U20", "-std=gnu89", 0i32, true, 0usize),
        ("U21", "-std=gnu23", 1i32, false, 1usize),
        ("U21", "-std=c11", 1i32, false, 1usize),
        ("U21", "-std=c99", 1i32, false, 1usize),
        ("U21", "-std=gnu89", 1i32, false, 1usize),
        ("U22", "-std=gnu23", 0i32, true, 0usize),
        ("U22", "-std=c11", 0i32, true, 0usize),
        ("U22", "-std=c99", 0i32, true, 0usize),
        ("U22", "-std=gnu89", 0i32, true, 0usize),
        ("U23", "-std=gnu23", 1i32, false, 1usize),
        ("U23", "-std=c11", 1i32, false, 1usize),
        ("U23", "-std=c99", 1i32, false, 1usize),
        ("U23", "-std=gnu89", 1i32, false, 1usize),
    ];
    for (tag, std, rc, obj, nd) in host.iter() {
        let got = one1009(dcc, &tmp, tag, src_of(tag), std);
        assert_eq!(got, (*rc, *obj, *nd), "{tag} {std}: 与宿主不齐\n src: {}", src_of(tag));
    }
    // 标户哨兵（同档差文 ⇒ 按实数钉住、不并格；动了要改钉留痕）。
    let resid: [(&str, &str, i32, bool, usize); 4] = [
        ("U12", "-std=gnu23", 1i32, false, 1usize), // 本站现读；宿主多的那一句归 🟢 `D975` 的恢复位差文户
        ("U12", "-std=c11", 1i32, false, 1usize), // 本站现读；宿主多的那一句归 🟢 `D975` 的恢复位差文户
        ("U12", "-std=c99", 1i32, false, 1usize), // 本站现读；宿主多的那一句归 🟢 `D975` 的恢复位差文户
        ("U12", "-std=gnu89", 1i32, false, 1usize), // 本站现读；宿主多的那一句归 🟢 `D975` 的恢复位差文户
    ];
    for (tag, std, rc, obj, nd) in resid.iter() {
        let got = one1009(dcc, &tmp, tag, src_of(tag), std);
        assert_eq!(got, (*rc, *obj, *nd), "{tag} {std}: 残面哨兵动了（户主见上一行 ⇒ 改钉要留痕）");
    }
    assert_eq!(host.len() + resid.len(), 92, "格子数不符 ⇒ 有格子没读数");
}

// ==== 复原腿（料源 .work_tmp/st_d1006/leg_d1006.rs，2026-11-07 事故复原第二批）
#[test]
fn d1006_old_style_table_after_prototype_matches_gcc() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn one1006(dcc: &str, tmp: &Path, tag: &str, src: &str, std: &str) -> (i32, bool, usize) {
        let csrc = tmp.join(format!("{tag}{std}.c"));
        let obj = tmp.join(format!("{tag}{std}.o"));
        fs::write(&csrc, format!("{src}\n")).unwrap();
        let _ = fs::remove_file(&obj);
        let out = Command::new(dcc)
            .env("DCC_NO_PARALLEL", "1")
            .args([std, "-c"])
            .arg(&csrc)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("compile");
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + String::from_utf8_lossy(&out.stderr).as_ref();
        let nd = text
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        (
            out.status.code().unwrap_or(-1),
            fs::metadata(&obj).map(|m| m.len() > 0).unwrap_or(false),
            nd,
        )
    }

    let tmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/tmp-d1006");
    fs::create_dir_all(&tmp).ok();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    fn src_of(tag: &str) -> &'static str {
        match tag {
            "X1" => "int f(int x) int x; { return 1; }",
            "X2" => "int f(a, b) int a; int b; { return a + b; }",
            "X3" => "int f(a, b) int a; { return a; }",
            "X4" => "int f(int x) int x; { return x; }",
            "X5" => "void g(); void f(a) int a; { }",
            "X6" => "int (*f(int x, int y))(int, int) { return 0; }",
            "X7" => "int f(x) x; { return x; }",
            "X8" => "int f(int x, ...) { return x; }",
            "X9" => "int f(a, b) int a; int b; { return a; }",
            _ => panic!("没登记的形"),
        }
    }

    let host: &[(&str, &str, i32, bool, usize)] = &[
        ("X1", "-std=gnu23", 1i32, false, 1usize),
        ("X1", "-std=c11", 1i32, false, 1usize),
        ("X1", "-std=c99", 1i32, false, 1usize),
        ("X1", "-std=gnu89", 1i32, false, 1usize),
        ("X4", "-std=gnu23", 1i32, false, 1usize),
        ("X4", "-std=c11", 1i32, false, 1usize),
        ("X4", "-std=c99", 1i32, false, 1usize),
        ("X4", "-std=gnu89", 1i32, false, 1usize),
        ("X6", "-std=gnu23", 0i32, true, 0usize),
        ("X6", "-std=c11", 0i32, true, 0usize),
        ("X6", "-std=c99", 0i32, true, 0usize),
        ("X6", "-std=gnu89", 0i32, true, 0usize),
        ("X8", "-std=gnu23", 0i32, true, 0usize),
        ("X8", "-std=c11", 0i32, true, 0usize),
        ("X8", "-std=c99", 0i32, true, 0usize),
        ("X8", "-std=gnu89", 0i32, true, 0usize),
    ];
    for (tag, std, rc, obj, nd) in host.iter() {
        let got = one1006(dcc, &tmp, tag, src_of(tag), std);
        assert_eq!(got, (*rc, *obj, *nd), "{tag} {std}: 与宿主不齐\n src: {}", src_of(tag));
    }
    // 标户哨兵（句子归别户 ⇒ 钉本站现读，户主点名在册）
    let resid: &[(&str, &str, i32, bool, usize, &str)] = &[
        ("X2", "-std=gnu23", 0i32, true, 1usize, "🟢 `D844`"),
        ("X2", "-std=c11", 0i32, true, 0usize, "🟢 `D844`"),
        ("X2", "-std=c99", 0i32, true, 0usize, "🟢 `D844`"),
        ("X2", "-std=gnu89", 0i32, true, 0usize, "🟢 `D844`"),
        ("X3", "-std=gnu23", 1i32, false, 2usize, "🔴 `D968`"),
        ("X3", "-std=c11", 1i32, false, 1usize, "🔴 `D968`"),
        ("X3", "-std=c99", 1i32, false, 1usize, "🔴 `D968`"),
        ("X3", "-std=gnu89", 0i32, true, 0usize, "🔴 `D968`"),
        ("X5", "-std=gnu23", 0i32, true, 1usize, "🟢 `D844`"),
        ("X5", "-std=c11", 0i32, true, 0usize, "🟢 `D844`"),
        ("X5", "-std=c99", 0i32, true, 0usize, "🟢 `D844`"),
        ("X5", "-std=gnu89", 0i32, true, 0usize, "🟢 `D844`"),
        ("X7", "-std=gnu23", 1i32, false, 6usize, "⚪ 在册语法那一户"),
        ("X7", "-std=c11", 1i32, false, 6usize, "⚪ 在册语法那一户"),
        ("X7", "-std=c99", 1i32, false, 6usize, "⚪ 在册语法那一户"),
        ("X7", "-std=gnu89", 1i32, false, 5usize, "⚪ 在册语法那一户"),
        ("X9", "-std=gnu23", 0i32, true, 1usize, "🟢 `D844`"),
        ("X9", "-std=c11", 0i32, true, 0usize, "🟢 `D844`"),
        ("X9", "-std=c99", 0i32, true, 0usize, "🟢 `D844`"),
        ("X9", "-std=gnu89", 0i32, true, 0usize, "🟢 `D844`"),
    ];
    for (tag, std, rc, obj, nd, owner) in resid.iter() {
        let got = one1006(dcc, &tmp, tag, src_of(tag), std);
        assert_eq!(got, (*rc, *obj, *nd), "{tag} {std}: 别户哨兵动了（户主 {owner}）");
    }
    assert_eq!(host.len() + resid.len(), 36, "格子数不符 ⇒ 有格子没读数");
}

// ==== 复原腿（料源 .work_tmp/st_d1010/leg_d1010.rs，2026-11-07 事故复原第二批）
#[test]
fn d1010_member_on_void_value_matches_gcc_side_by_side() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    let pid = std::process::id();
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("d1010-{pid}"));
    fs::create_dir_all(&dir).expect("tmpdir");
    let src_of = |tag: &str| -> &'static str {
        match tag {
            "M1" => "void g(void); struct S { int m; }; int f(void){ return g().m; }",
            "M2" => "void g(void); int f(void){ return g().m; }",
            "M3" => "void g(void); int f(void){ g().m = 1; return 0; }",
            "M4" => "void g(void); int f(void){ return g()->m; }",
            "M5" => "void g(void); int f(void){ (g().m, 1); return 0; }",
            "M6" => "void g(void); int f(void){ return (0 ? g() : g()).m; }",
            "M7" => "void v; int f(void){ return v.m; }",
            "M8" => "typedef void V; V v; int f(void){ return v.m; }",
            "M9" => "void *p; int f(void){ return p->m; }",
            "M10" => "void *p; int f(void){ return p.m; }",
            "M11" => "int i; int f(void){ return i.m; }",
            "M12" => "double d; int f(void){ return d->m; }",
            "M13" => "int a[2]; int f(void){ return a.b; }",
            "M14" => "int a[2]; int f(void){ return a->b; }",
            "M15" => "int q(void); int f(void){ return q.a; }",
            "M16" => "void g(void); int f(void){ return unknown().m; }",
            "M17" => "int f(void){ return unknown()->m; }",
            "M18" => "struct S; int f(void){ struct S s; return s.m; }",
            "M19" => "struct S; int f(void){ struct S *p; return p->m; }",
            "M20" => "enum E { E0 } e; int f(void){ return e.m; }",
            "M21" => "_Bool b; int f(void){ return b.m; }",
            "M22" => "void g(void); struct S { int m; } s; int f(void){ return (g(), s).m; }",
            "M23" => "void g(void); int f(void){ return sizeof (g().m); }",
            "M24" => "void g(void); int f(void){ return -g().m; }",
            "M25" => "struct S { int m; }; void g(void); int f(void){ return g().m + 1; }",
            "M26" => "struct N { int n; }; struct S { struct N m; }; void g(void); int f(void){ return g().m.n; }",
            "M28" => "struct S { int m; } *p; int f(void){ return p.m; }",
            "M29" => "void g(void); int f(void){ return g().m == 0; }",
            "M30" => "void g(void); int f(void){ return (int) g().m; }",
            "M31" => "void g(void); int f(void){ g().m; return 0; }",
            "M32" => "struct S { int m; }; void g(void); int f(void){ return g()->m; }",
            "M33" => "void g(void); int f(void){ return unknown().m.m; }",
            "M35" => "void g(void); struct S { int m; }; int f(void){ struct S s = { g().m }; return s.m; }",
            _ => unreachable!("腿里的形不在尺上"),
        }
    };
    // 逐格与**宿主**同 (rc, 产物)（修前 14 形 × 四档 = 56 枚红线格 ⇒ 本腿一格都不放过）。
    // 句数：SAME 形 = 宿主那枚数，残面形 = 本站现读那枚数（最后一列点户主）。
    let cells: &[(&str, &str, i32, bool, usize, &str)] = &[
        ("M1", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M1", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M1", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M1", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M2", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M2", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M2", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M2", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M3", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M3", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M3", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M3", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M4", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M4", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M4", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M4", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M5", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M5", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M5", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M5", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M6", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M6", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M6", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M6", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        (
            "M7",
            "-std=gnu23",
            1i32,
            false,
            2usize,
            "⚪ `D1035`（`void v;` 在声明处被丢 ⇒ 多交 undeclared + note）",
        ),
        (
            "M7",
            "-std=c11",
            1i32,
            false,
            2usize,
            "⚪ `D1035`（`void v;` 在声明处被丢 ⇒ 多交 undeclared + note）",
        ),
        (
            "M7",
            "-std=c99",
            1i32,
            false,
            2usize,
            "⚪ `D1035`（`void v;` 在声明处被丢 ⇒ 多交 undeclared + note）",
        ),
        (
            "M7",
            "-std=gnu89",
            1i32,
            false,
            2usize,
            "⚪ `D1035`（`void v;` 在声明处被丢 ⇒ 多交 undeclared + note）",
        ),
        (
            "M8",
            "-std=gnu23",
            1i32,
            false,
            2usize,
            "⚪ `D1035`（typedef 出来的 `void` 同格）",
        ),
        (
            "M8",
            "-std=c11",
            1i32,
            false,
            2usize,
            "⚪ `D1035`（typedef 出来的 `void` 同格）",
        ),
        (
            "M8",
            "-std=c99",
            1i32,
            false,
            2usize,
            "⚪ `D1035`（typedef 出来的 `void` 同格）",
        ),
        (
            "M8",
            "-std=gnu89",
            1i32,
            false,
            2usize,
            "⚪ `D1035`（typedef 出来的 `void` 同格）",
        ),
        (
            "M9",
            "-std=gnu23",
            1i32,
            false,
            2usize,
            "⚪ `D1036`（`void *` 穿一层时少 «dereferencing ‘void *’ pointer» 那枚 warning）",
        ),
        (
            "M9",
            "-std=c11",
            1i32,
            false,
            2usize,
            "⚪ `D1036`（`void *` 穿一层时少 «dereferencing ‘void *’ pointer» 那枚 warning）",
        ),
        (
            "M9",
            "-std=c99",
            1i32,
            false,
            2usize,
            "⚪ `D1036`（`void *` 穿一层时少 «dereferencing ‘void *’ pointer» 那枚 warning）",
        ),
        (
            "M9",
            "-std=gnu89",
            1i32,
            false,
            2usize,
            "⚪ `D1036`（`void *` 穿一层时少 «dereferencing ‘void *’ pointer» 那枚 warning）",
        ),
        ("M10", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M10", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M10", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M10", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M11", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M11", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M11", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M11", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M12", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M12", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M12", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M12", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M13", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M13", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M13", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M13", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M14", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M14", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M14", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M14", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M15", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M15", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M15", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M15", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M16", "-std=gnu23", 1i32, false, 2usize, "宿主同读"),
        ("M16", "-std=c11", 1i32, false, 2usize, "宿主同读"),
        ("M16", "-std=c99", 1i32, false, 2usize, "宿主同读"),
        ("M16", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M17", "-std=gnu23", 1i32, false, 2usize, "宿主同读"),
        ("M17", "-std=c11", 1i32, false, 2usize, "宿主同读"),
        ("M17", "-std=c99", 1i32, false, 2usize, "宿主同读"),
        ("M17", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        (
            "M18",
            "-std=gnu23",
            1i32,
            false,
            2usize,
            "🔴 `D872`（不完整类型那一问：宿主答完 storage size 就收，本站多答成员名）",
        ),
        (
            "M18",
            "-std=c11",
            1i32,
            false,
            2usize,
            "🔴 `D872`（不完整类型那一问：宿主答完 storage size 就收，本站多答成员名）",
        ),
        (
            "M18",
            "-std=c99",
            1i32,
            false,
            2usize,
            "🔴 `D872`（不完整类型那一问：宿主答完 storage size 就收，本站多答成员名）",
        ),
        (
            "M18",
            "-std=gnu89",
            1i32,
            false,
            2usize,
            "🔴 `D872`（不完整类型那一问：宿主答完 storage size 就收，本站多答成员名）",
        ),
        (
            "M19",
            "-std=gnu23",
            1i32,
            false,
            1usize,
            "🔴 `D872`（不完整类型那一问：«invalid use of undefined type ‘struct S’» 没交）",
        ),
        (
            "M19",
            "-std=c11",
            1i32,
            false,
            1usize,
            "🔴 `D872`（不完整类型那一问：«invalid use of undefined type ‘struct S’» 没交）",
        ),
        (
            "M19",
            "-std=c99",
            1i32,
            false,
            1usize,
            "🔴 `D872`（不完整类型那一问：«invalid use of undefined type ‘struct S’» 没交）",
        ),
        (
            "M19",
            "-std=gnu89",
            1i32,
            false,
            1usize,
            "🔴 `D872`（不完整类型那一问：«invalid use of undefined type ‘struct S’» 没交）",
        ),
        ("M20", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M20", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M20", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M20", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M21", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M21", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M21", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M21", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M22", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("M22", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("M22", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("M22", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("M23", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M23", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M23", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M23", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M24", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M24", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M24", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M24", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M25", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M25", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M25", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M25", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        (
            "M26",
            "-std=gnu23",
            1i32,
            false,
            2usize,
            "⚪ `D1037`（成员那一问之后的 cascade 没收住）",
        ),
        (
            "M26",
            "-std=c11",
            1i32,
            false,
            2usize,
            "⚪ `D1037`（成员那一问之后的 cascade 没收住）",
        ),
        (
            "M26",
            "-std=c99",
            1i32,
            false,
            2usize,
            "⚪ `D1037`（成员那一问之后的 cascade 没收住）",
        ),
        (
            "M26",
            "-std=gnu89",
            1i32,
            false,
            2usize,
            "⚪ `D1037`（成员那一问之后的 cascade 没收住）",
        ),
        (
            "M28",
            "-std=gnu23",
            1i32,
            false,
            1usize,
            "⚪ `D1038`（指针用 `.` 时宿主那句 «is a pointer; did you mean to use ‘->’?»）",
        ),
        (
            "M28",
            "-std=c11",
            1i32,
            false,
            1usize,
            "⚪ `D1038`（指针用 `.` 时宿主那句 «is a pointer; did you mean to use ‘->’?»）",
        ),
        (
            "M28",
            "-std=c99",
            1i32,
            false,
            1usize,
            "⚪ `D1038`（指针用 `.` 时宿主那句 «is a pointer; did you mean to use ‘->’?»）",
        ),
        (
            "M28",
            "-std=gnu89",
            1i32,
            false,
            1usize,
            "⚪ `D1038`（指针用 `.` 时宿主那句 «is a pointer; did you mean to use ‘->’?»）",
        ),
        ("M29", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M29", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M29", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M29", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M30", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M30", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M30", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M30", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M31", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M31", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M31", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M31", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("M32", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M32", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M32", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M32", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        (
            "M33",
            "-std=gnu23",
            1i32,
            false,
            3usize,
            "⚪ `D1037`（成员那一问之后的 cascade 没收住）",
        ),
        (
            "M33",
            "-std=c11",
            1i32,
            false,
            3usize,
            "⚪ `D1037`（成员那一问之后的 cascade 没收住）",
        ),
        (
            "M33",
            "-std=c99",
            1i32,
            false,
            3usize,
            "⚪ `D1037`（成员那一问之后的 cascade 没收住）",
        ),
        (
            "M33",
            "-std=gnu89",
            1i32,
            false,
            2usize,
            "⚪ `D1037`（成员那一问之后的 cascade 没收住）",
        ),
        ("M35", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("M35", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("M35", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("M35", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
    ];
    for (tag, std, rc, obj, n, owner) in cells.iter() {
        let csrc = dir.join(format!("dcc-d1010-{tag}-{std}-{pid}.c"));
        fs::write(&csrc, format!("{}\n", src_of(tag))).expect("写源");
        let dobj = dir.join(format!("dcc-d1010-{tag}-{std}-{pid}.o"));
        let d = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D1010 {tag} {std}: rc 与宿主不同");
        assert_eq!(dobj.exists(), *obj, "D1010 {tag} {std}: 产物与宿主不同");
        assert_eq!(dn, *n, "D1010 {tag} {std}: 句数与钉的死值不同（户主 {owner}）");
        let _ = fs::remove_file(&csrc);
        let _ = fs::remove_file(&dobj);
    }
    assert_eq!(cells.len(), 33 * 4, "格子数不符 ⇒ 有形没读数");
}

// ==== 复原腿（料源 .work_tmp/st_d1017/leg_d1017.rs，2026-11-07 事故复原第二批）
#[test]
fn d1017_asm_in_expression_position_matches_gcc_side_by_side() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    let pid = std::process::id();
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("d1017-{pid}"));
    fs::create_dir_all(&dir).expect("tmpdir");
    let src_of = |tag: &str| -> &'static str {
        match tag {
            "G1" => "int f(int x){ int r; r = __asm__(\"nop\" : \"=r\"(x) : \"0\"(x)); return r; }",
            "G2" => "int f(int x){ return __asm__(\"nop\" : \"=r\"(x) : \"0\"(x)); }",
            "G3" => "int f(void){ int r; r = __asm__(\"nop\"); return r; }",
            "G4" => "int f(void){ int r; r = asm(\"nop\"); return r; }",
            "G5" => "int f(int x){ int r; r = __asm__(\"nop\" : \"=r\"(x)); return r; }",
            "G6" => "int f(int x){ int r; r = 1 + __asm__(\"nop\"); return r; }",
            "G7" => "int f(int x){ if (__asm__(\"nop\")) return 1; return x; }",
            "G8" => "int f(void){ return sizeof __asm__(\"nop\"); }",
            "G9" => "void f(void){ __asm__(\"nop\"); }",
            "G10" => "void f(int x){ __asm__(\"nop\" : \"=r\"(x)); }",
            "G11" => "void f(void){ __asm__ __volatile__(\"nop\"); }",
            "G12" => "int f(void){ int r; r = __asm__ __volatile__(\"nop\"); return r; }",
            "G13" => "int v = __asm__(\"nop\");",
            "G14" => "struct S{int a;}; struct S s = { .a = __asm__(\"nop\") };",
            "G15" => "int f(int x){ int a[] = { __asm__(\"nop\") }; return a[0] + x; }",
            "G16" => "void f(void){ int (*p)(void); p = __asm__(\"nop\"); }",
            "G17" => "int f(int x){ return (__asm__(\"nop\"), x); }",
            "G18" => "void f(int x){ switch (__asm__(\"nop\")) { case 1: break; } }",
            "G19" => "int f(int x){ int r; r = (int) __asm__(\"nop\"); return r + x; }",
            "G20" => "void f(void){ extern int q; q = asm volatile (\"nop\"); }",
            "G21" => "void f(int x){ __asm__(\"nop\"); x = __asm__(\"nop\"); }",
            "G22" => "void f(int x){ __asm__(\"nop\" : \"=r\"(x)); x = x; }",
            "G23" => "int f(int x){ return ({ __asm__(\"nop\"); 0; }); }",
            "G24" => "void f(void){ asm(\"nop\"); }",
            "G25" => "int f(int x){ int y = ({ __asm__(\"nop\" : \"=r\"(x)); }); return y; }",
            "G26" => "int v = ({ __asm__(\"nop\"); 1; });",
            "G27" => "void f(int x){ if (x) __asm__(\"nop\"); else __asm__(\"nop\" : \"=r\"(x)); }",
            "G28" => "void f(int x){ __asm__(\"nop\" : \"=r\"(__asm__(\"x\"))); }",
            _ => unreachable!("腿里的形不在尺上"),
        }
    };
    // 逐格与**宿主**同 (rc, 产物)：主尺修前 20 枚红线格（5 形假收 × 四档）
    // ⇒ 本腿一格都不放过。句数：SAME 形钉宿主的枚数；只错文字的残面（G4、G20）与仍红线的
    // 残面（G24、G25）钉**本站现读**，户主见末列（⚪ `D1041`）。
    let cells: &[(&str, &str, i32, bool, usize, &str)] = &[
        ("G1", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G1", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G1", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G1", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G2", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G2", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G2", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G2", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G3", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G3", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G3", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G3", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G4", "-std=gnu23", 1i32, false, 1usize, "⚪ `D1041`（严格档 `c11`/`c99` 里裸 `asm` 不是关键字 ⇒ 宿主把它当标识符读，交 «implicit declaration of function ‘asm’»；本站一律按关键字问语法错：rc/产物/列全同，只文字）"),
        ("G4", "-std=c11", 1i32, false, 1usize, "⚪ `D1041`（严格档 `c11`/`c99` 里裸 `asm` 不是关键字 ⇒ 宿主把它当标识符读，交 «implicit declaration of function ‘asm’»；本站一律按关键字问语法错：rc/产物/列全同，只文字）"),
        ("G4", "-std=c99", 1i32, false, 1usize, "⚪ `D1041`（严格档 `c11`/`c99` 里裸 `asm` 不是关键字 ⇒ 宿主把它当标识符读，交 «implicit declaration of function ‘asm’»；本站一律按关键字问语法错：rc/产物/列全同，只文字）"),
        ("G4", "-std=gnu89", 1i32, false, 1usize, "⚪ `D1041`（严格档 `c11`/`c99` 里裸 `asm` 不是关键字 ⇒ 宿主把它当标识符读，交 «implicit declaration of function ‘asm’»；本站一律按关键字问语法错：rc/产物/列全同，只文字）"),
        ("G5", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G5", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G5", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G5", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G6", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G6", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G6", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G6", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G7", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G7", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G7", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G7", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G8", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G8", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G8", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G8", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G9", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("G9", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("G9", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("G9", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("G10", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("G10", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("G10", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("G10", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("G11", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("G11", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("G11", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("G11", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("G12", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G12", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G12", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G12", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G13", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G13", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G13", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G13", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G14", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G14", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G14", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G14", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G15", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G15", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G15", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G15", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G16", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G16", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G16", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G16", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G17", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G17", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G17", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G17", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G18", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G18", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G18", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G18", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G19", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G19", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G19", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G19", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G20", "-std=gnu23", 1i32, false, 1usize, "⚪ `D1041`（同上：宿主在 `c11`/`c99` 交 «‘asm’ undeclared» + note + «expected ‘;’ before ‘volatile’» 两错一注；本站一枚语法错 ⇒ 句数与文字少，rc/产物/首列同）"),
        ("G20", "-std=c11", 1i32, false, 1usize, "⚪ `D1041`（同上：宿主在 `c11`/`c99` 交 «‘asm’ undeclared» + note + «expected ‘;’ before ‘volatile’» 两错一注；本站一枚语法错 ⇒ 句数与文字少，rc/产物/首列同）"),
        ("G20", "-std=c99", 1i32, false, 1usize, "⚪ `D1041`（同上：宿主在 `c11`/`c99` 交 «‘asm’ undeclared» + note + «expected ‘;’ before ‘volatile’» 两错一注；本站一枚语法错 ⇒ 句数与文字少，rc/产物/首列同）"),
        ("G20", "-std=gnu89", 1i32, false, 1usize, "⚪ `D1041`（同上：宿主在 `c11`/`c99` 交 «‘asm’ undeclared» + note + «expected ‘;’ before ‘volatile’» 两错一注；本站一枚语法错 ⇒ 句数与文字少，rc/产物/首列同）"),
        ("G21", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G21", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G21", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G21", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G22", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("G22", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("G22", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("G22", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("G23", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("G23", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("G23", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("G23", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("G24", "-std=gnu23", 0i32, true, 0usize, "⚪ `D1041`（语句位的裸 `asm`：严格档宿主当标识符调用读 ⇒ `rc=1` 不落产物，本站按关键字收成 asm 语句 ⇒ `rc=0` 落产物 = **假收红线仍在**，修前修后同格，与本户那一问无关）"),
        ("G24", "-std=c11", 0i32, true, 0usize, "⚪ `D1041`（语句位的裸 `asm`：严格档宿主当标识符调用读 ⇒ `rc=1` 不落产物，本站按关键字收成 asm 语句 ⇒ `rc=0` 落产物 = **假收红线仍在**，修前修后同格，与本户那一问无关）"),
        ("G24", "-std=c99", 0i32, true, 0usize, "⚪ `D1041`（语句位的裸 `asm`：严格档宿主当标识符调用读 ⇒ `rc=1` 不落产物，本站按关键字收成 asm 语句 ⇒ `rc=0` 落产物 = **假收红线仍在**，修前修后同格，与本户那一问无关）"),
        ("G24", "-std=gnu89", 0i32, true, 0usize, "⚪ `D1041`（语句位的裸 `asm`：严格档宿主当标识符调用读 ⇒ `rc=1` 不落产物，本站按关键字收成 asm 语句 ⇒ `rc=0` 落产物 = **假收红线仍在**，修前修后同格，与本户那一问无关）"),
        ("G25", "-std=gnu23", 0i32, true, 0usize, "⚪ `D1042`（🟢 `D1003` 的「不作答」那一格过了头：语句表达式 `({ asm(\"nop\" : \"=r\"(x)); })` 的**末位是一枚 asm 语句**时宿主照问 ①族 «void value not ignored as it ought to be»（1:23、`rc=1` 不落产物，四档同判），本站因那格让位 ⇒ 零句 + 落产物 = 假收红线；**修前既存**、与本户那一问无关（本户只把表达式位的 asm 换成语法错，值读者根本见不到 `AsmExpr`））"),
        ("G25", "-std=c11", 0i32, true, 0usize, "⚪ `D1042`（🟢 `D1003` 的「不作答」那一格过了头：语句表达式 `({ asm(\"nop\" : \"=r\"(x)); })` 的**末位是一枚 asm 语句**时宿主照问 ①族 «void value not ignored as it ought to be»（1:23、`rc=1` 不落产物，四档同判），本站因那格让位 ⇒ 零句 + 落产物 = 假收红线；**修前既存**、与本户那一问无关（本户只把表达式位的 asm 换成语法错，值读者根本见不到 `AsmExpr`））"),
        ("G25", "-std=c99", 0i32, true, 0usize, "⚪ `D1042`（🟢 `D1003` 的「不作答」那一格过了头：语句表达式 `({ asm(\"nop\" : \"=r\"(x)); })` 的**末位是一枚 asm 语句**时宿主照问 ①族 «void value not ignored as it ought to be»（1:23、`rc=1` 不落产物，四档同判），本站因那格让位 ⇒ 零句 + 落产物 = 假收红线；**修前既存**、与本户那一问无关（本户只把表达式位的 asm 换成语法错，值读者根本见不到 `AsmExpr`））"),
        ("G25", "-std=gnu89", 0i32, true, 0usize, "⚪ `D1042`（🟢 `D1003` 的「不作答」那一格过了头：语句表达式 `({ asm(\"nop\" : \"=r\"(x)); })` 的**末位是一枚 asm 语句**时宿主照问 ①族 «void value not ignored as it ought to be»（1:23、`rc=1` 不落产物，四档同判），本站因那格让位 ⇒ 零句 + 落产物 = 假收红线；**修前既存**、与本户那一问无关（本户只把表达式位的 asm 换成语法错，值读者根本见不到 `AsmExpr`））"),
        ("G26", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G26", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G26", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G26", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
        ("G27", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("G27", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("G27", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("G27", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("G28", "-std=gnu23", 1i32, false, 1usize, "宿主同读"),
        ("G28", "-std=c11", 1i32, false, 1usize, "宿主同读"),
        ("G28", "-std=c99", 1i32, false, 1usize, "宿主同读"),
        ("G28", "-std=gnu89", 1i32, false, 1usize, "宿主同读"),
    ];
    for (tag, std, rc, obj, n, owner) in cells.iter() {
        let csrc = dir.join(format!("dcc-d1017-{tag}-{std}-{pid}.c"));
        fs::write(&csrc, format!("{}\n", src_of(tag))).expect("写源");
        let dobj = dir.join(format!("dcc-d1017-{tag}-{std}-{pid}.o"));
        let d = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D1017 {tag} {std}: rc 与宿主不同");
        assert_eq!(dobj.exists(), *obj, "D1017 {tag} {std}: 产物与宿主不同");
        assert_eq!(dn, *n, "D1017 {tag} {std}: 句数与钉的死值不同（户主 {owner}）");
        let _ = fs::remove_file(&csrc);
        let _ = fs::remove_file(&dobj);
    }
    assert_eq!(cells.len(), 28 * 4, "格子数不符 ⇒ 有形没读数");
}

// ==== 复原腿（料源 .work_tmp/st_d1018/leg_d1018.rs，2026-11-07 事故复原第二批）
#[test]
fn d1018_void_pointer_deref_matches_gcc_side_by_side() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    let pid = std::process::id();
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("d1018-{pid}"));
    fs::create_dir_all(&dir).expect("tmpdir");
    let src_of = |tag: &str| -> &'static str {
        match tag {
            "N1" => "void f(void *vp, int i){ vp[i]; }",
            "N2" => "int f(void *vp, int i){ return (vp[i], 1); }",
            "N3" => "int f(void *vp, int i){ return vp[i]; }",
            "N4" => "void f(void *vp, int i){ vp[i] = 1; }",
            "N5" => "int f(void *vp, int i){ return sizeof vp[i]; }",
            "N6" => "void f(void *vp){ *vp; }",
            "N7" => "void f(void *vp){ *vp = 1; }",
            "N8" => "int f(void *vp){ return *vp; }",
            "N9" => "void *vp; int f(void){ return vp[0] + 1; }",
            "N10" => "void f(void *vp, int i){ (void)vp[i]; }",
            "N11" => "struct S{int m;}; void f(void *p){ p->m; }",
            "N12" => "void g(void); int f(void){ g(); return 0; }",
            "N13" => "void g(void); int f(void){ (g(), 1); return 0; }",
            "N14" => "void f(int *ip, int i){ ip[i]; }",
            "N15" => "void f(const void *vp, int i){ vp[i]; }",
            "N16" => "void f(void *vp, int i){ vp[i], 1; }",
            "N17" => "void f(void *vp, int i){ if (vp[i]) {} }",
            "N18" => "void f(void *vp, int i){ while (vp[i]) break; }",
            "N19" => "void f(void *vp, int i){ for (;vp[i];) break; }",
            "N21" => "void f(void *vp, int i){ vp[i]++; }",
            "N23" => "void f(void *vp, int i){ 1 + vp[i]; }",
            "N24" => "void f(void *vp, int i){ (void)(vp[i] + 1); }",
            "N25" => "void f(void *vp, int i){ vp[i] ? 1 : 2; }",
            "N26" => "int f(void *vp, int i){ return vp ? vp[i] : 0; }",
            "N28" => "void f(void **pp, int i){ pp[i]; }",
            "N29" => "void f(void *vp, int i){ vp[i] == 0; }",
            "N30" => "void f(void *vp, int i){ q = vp[i]; }",
            "N31" => "void f(void *vp, int i){ vp[0][1]; }",
            "N32" => "int f(void *vp){ return sizeof *vp; }",
            "N33" => "int f(void *vp, int i){ return _Alignof (vp[i]); }",
            "N34" => "int f(int *ip){ return sizeof *ip; }",
            "N35" => "struct S{int m;}; void f(void *p){ p->m; }",
            "N36" => "void f(const void *cp){ *cp; }",
            "N37" => "void f(void *vp){ *(vp + 1); }",
            "N38" => "void f(void *vp, int i){ vp[i] = vp[0]; }",
            "N39" => "void f(void *vp, int i){ return vp[i]; }",
            _ => unreachable!("腿里的形不在尺上"),
        }
    };
    // 逐格与**宿主**同 (rc, 产物)：修前 36 枚红线格（8 形过拒 + 1 形假收）
    // ⇒ 本腿一格都不放过。句数：SAME/残面形分别钉宿主/本站现读那枚数（户主在最后一列点名）。
    let cells: &[(&str, &str, i32, bool, usize, &str)] = &[
        ("N1", "-std=gnu23", 0i32, true, 1usize, "宿主同读"),
        ("N1", "-std=c11", 0i32, true, 1usize, "宿主同读"),
        ("N1", "-std=c99", 0i32, true, 1usize, "宿主同读"),
        ("N1", "-std=gnu89", 0i32, true, 1usize, "宿主同读"),
        ("N2", "-std=gnu23", 0i32, true, 1usize, "宿主同读"),
        ("N2", "-std=c11", 0i32, true, 1usize, "宿主同读"),
        ("N2", "-std=c99", 0i32, true, 1usize, "宿主同读"),
        ("N2", "-std=gnu89", 0i32, true, 1usize, "宿主同读"),
        (
            "N3",
            "-std=gnu23",
            1i32,
            false,
            2usize,
            "⚪ `D1039`（下标节点的落点：宿主的句子指 `[`，本站指节点起点）",
        ),
        (
            "N3",
            "-std=c11",
            1i32,
            false,
            2usize,
            "⚪ `D1039`（下标节点的落点：宿主的句子指 `[`，本站指节点起点）",
        ),
        (
            "N3",
            "-std=c99",
            1i32,
            false,
            2usize,
            "⚪ `D1039`（下标节点的落点：宿主的句子指 `[`，本站指节点起点）",
        ),
        (
            "N3",
            "-std=gnu89",
            1i32,
            false,
            2usize,
            "⚪ `D1039`（下标节点的落点：宿主的句子指 `[`，本站指节点起点）",
        ),
        ("N4", "-std=gnu23", 1i32, false, 2usize, "宿主同读"),
        ("N4", "-std=c11", 1i32, false, 2usize, "宿主同读"),
        ("N4", "-std=c99", 1i32, false, 2usize, "宿主同读"),
        ("N4", "-std=gnu89", 1i32, false, 2usize, "宿主同读"),
        ("N5", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("N5", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("N5", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("N5", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("N6", "-std=gnu23", 0i32, true, 1usize, "宿主同读"),
        ("N6", "-std=c11", 0i32, true, 1usize, "宿主同读"),
        ("N6", "-std=c99", 0i32, true, 1usize, "宿主同读"),
        ("N6", "-std=gnu89", 0i32, true, 1usize, "宿主同读"),
        ("N7", "-std=gnu23", 1i32, false, 2usize, "宿主同读"),
        ("N7", "-std=c11", 1i32, false, 2usize, "宿主同读"),
        ("N7", "-std=c99", 1i32, false, 2usize, "宿主同读"),
        ("N7", "-std=gnu89", 1i32, false, 2usize, "宿主同读"),
        ("N8", "-std=gnu23", 1i32, false, 2usize, "宿主同读"),
        ("N8", "-std=c11", 1i32, false, 2usize, "宿主同读"),
        ("N8", "-std=c99", 1i32, false, 2usize, "宿主同读"),
        ("N8", "-std=gnu89", 1i32, false, 2usize, "宿主同读"),
        ("N9", "-std=gnu23", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N9", "-std=c11", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N9", "-std=c99", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N9", "-std=gnu89", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N10", "-std=gnu23", 0i32, true, 1usize, "宿主同读"),
        ("N10", "-std=c11", 0i32, true, 1usize, "宿主同读"),
        ("N10", "-std=c99", 0i32, true, 1usize, "宿主同读"),
        ("N10", "-std=gnu89", 0i32, true, 1usize, "宿主同读"),
        ("N11", "-std=gnu23", 1i32, false, 2usize, "宿主同读"),
        ("N11", "-std=c11", 1i32, false, 2usize, "宿主同读"),
        ("N11", "-std=c99", 1i32, false, 2usize, "宿主同读"),
        ("N11", "-std=gnu89", 1i32, false, 2usize, "宿主同读"),
        ("N12", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("N12", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("N12", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("N12", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("N13", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("N13", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("N13", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("N13", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("N14", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("N14", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("N14", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("N14", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("N15", "-std=gnu23", 0i32, true, 1usize, "宿主同读"),
        ("N15", "-std=c11", 0i32, true, 1usize, "宿主同读"),
        ("N15", "-std=c99", 0i32, true, 1usize, "宿主同读"),
        ("N15", "-std=gnu89", 0i32, true, 1usize, "宿主同读"),
        ("N16", "-std=gnu23", 0i32, true, 1usize, "宿主同读"),
        ("N16", "-std=c11", 0i32, true, 1usize, "宿主同读"),
        ("N16", "-std=c99", 0i32, true, 1usize, "宿主同读"),
        ("N16", "-std=gnu89", 0i32, true, 1usize, "宿主同读"),
        ("N17", "-std=gnu23", 1i32, false, 2usize, "宿主同读"),
        ("N17", "-std=c11", 1i32, false, 2usize, "宿主同读"),
        ("N17", "-std=c99", 1i32, false, 2usize, "宿主同读"),
        ("N17", "-std=gnu89", 1i32, false, 2usize, "宿主同读"),
        ("N18", "-std=gnu23", 1i32, false, 2usize, "宿主同读"),
        ("N18", "-std=c11", 1i32, false, 2usize, "宿主同读"),
        ("N18", "-std=c99", 1i32, false, 2usize, "宿主同读"),
        ("N18", "-std=gnu89", 1i32, false, 2usize, "宿主同读"),
        ("N19", "-std=gnu23", 1i32, false, 2usize, "宿主同读"),
        ("N19", "-std=c11", 1i32, false, 2usize, "宿主同读"),
        ("N19", "-std=c99", 1i32, false, 2usize, "宿主同读"),
        ("N19", "-std=gnu89", 1i32, false, 2usize, "宿主同读"),
        ("N21", "-std=gnu23", 1i32, false, 2usize, "宿主同读"),
        ("N21", "-std=c11", 1i32, false, 2usize, "宿主同读"),
        ("N21", "-std=c99", 1i32, false, 2usize, "宿主同读"),
        ("N21", "-std=gnu89", 1i32, false, 2usize, "宿主同读"),
        ("N23", "-std=gnu23", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N23", "-std=c11", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N23", "-std=c99", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N23", "-std=gnu89", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N24", "-std=gnu23", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N24", "-std=c11", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N24", "-std=c99", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N24", "-std=gnu89", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N25", "-std=gnu23", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N25", "-std=c11", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N25", "-std=c99", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N25", "-std=gnu89", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N26", "-std=gnu23", 1i32, false, 2usize, "宿主同读"),
        ("N26", "-std=c11", 1i32, false, 2usize, "宿主同读"),
        ("N26", "-std=c99", 1i32, false, 2usize, "宿主同读"),
        ("N26", "-std=gnu89", 1i32, false, 2usize, "宿主同读"),
        ("N28", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("N28", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("N28", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("N28", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("N29", "-std=gnu23", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N29", "-std=c11", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N29", "-std=c99", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N29", "-std=gnu89", 1i32, false, 2usize, "⚪ `D1039`（同上）"),
        ("N30", "-std=gnu23", 1i32, false, 3usize, "宿主同读"),
        ("N30", "-std=c11", 1i32, false, 3usize, "宿主同读"),
        ("N30", "-std=c99", 1i32, false, 3usize, "宿主同读"),
        ("N30", "-std=gnu89", 1i32, false, 3usize, "宿主同读"),
        ("N31", "-std=gnu23", 1i32, false, 2usize, "⚪ `D1039`（外层那一枚下标同一格）"),
        ("N31", "-std=c11", 1i32, false, 2usize, "⚪ `D1039`（外层那一枚下标同一格）"),
        ("N31", "-std=c99", 1i32, false, 2usize, "⚪ `D1039`（外层那一枚下标同一格）"),
        ("N31", "-std=gnu89", 1i32, false, 2usize, "⚪ `D1039`（外层那一枚下标同一格）"),
        ("N32", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("N32", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("N32", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("N32", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("N33", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("N33", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("N33", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("N33", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("N34", "-std=gnu23", 0i32, true, 0usize, "宿主同读"),
        ("N34", "-std=c11", 0i32, true, 0usize, "宿主同读"),
        ("N34", "-std=c99", 0i32, true, 0usize, "宿主同读"),
        ("N34", "-std=gnu89", 0i32, true, 0usize, "宿主同读"),
        ("N35", "-std=gnu23", 1i32, false, 2usize, "宿主同读"),
        ("N35", "-std=c11", 1i32, false, 2usize, "宿主同读"),
        ("N35", "-std=c99", 1i32, false, 2usize, "宿主同读"),
        ("N35", "-std=gnu89", 1i32, false, 2usize, "宿主同读"),
        ("N36", "-std=gnu23", 0i32, true, 1usize, "宿主同读"),
        ("N36", "-std=c11", 0i32, true, 1usize, "宿主同读"),
        ("N36", "-std=c99", 0i32, true, 1usize, "宿主同读"),
        ("N36", "-std=gnu89", 0i32, true, 1usize, "宿主同读"),
        ("N37", "-std=gnu23", 0i32, true, 1usize, "宿主同读"),
        ("N37", "-std=c11", 0i32, true, 1usize, "宿主同读"),
        ("N37", "-std=c99", 0i32, true, 1usize, "宿主同读"),
        ("N37", "-std=gnu89", 0i32, true, 1usize, "宿主同读"),
        (
            "N38",
            "-std=gnu23",
            1i32,
            false,
            3usize,
            "⚪ `D1040`（两端都是 void 的赋值：lower 期那一问被 parse 期的硬错闸挡掉 ⇒ 少一句）",
        ),
        (
            "N38",
            "-std=c11",
            1i32,
            false,
            3usize,
            "⚪ `D1040`（两端都是 void 的赋值：lower 期那一问被 parse 期的硬错闸挡掉 ⇒ 少一句）",
        ),
        (
            "N38",
            "-std=c99",
            1i32,
            false,
            3usize,
            "⚪ `D1040`（两端都是 void 的赋值：lower 期那一问被 parse 期的硬错闸挡掉 ⇒ 少一句）",
        ),
        (
            "N38",
            "-std=gnu89",
            1i32,
            false,
            3usize,
            "⚪ `D1040`（两端都是 void 的赋值：lower 期那一问被 parse 期的硬错闸挡掉 ⇒ 少一句）",
        ),
        ("N39", "-std=gnu23", 0i32, true, 1usize, "宿主同读"),
        ("N39", "-std=c11", 0i32, true, 1usize, "宿主同读"),
        ("N39", "-std=c99", 0i32, true, 1usize, "宿主同读"),
        ("N39", "-std=gnu89", 0i32, true, 1usize, "宿主同读"),
    ];
    for (tag, std, rc, obj, n, owner) in cells.iter() {
        let csrc = dir.join(format!("dcc-d1018-{tag}-{std}-{pid}.c"));
        fs::write(&csrc, format!("{}\n", src_of(tag))).expect("写源");
        let dobj = dir.join(format!("dcc-d1018-{tag}-{std}-{pid}.o"));
        let d = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D1018 {tag} {std}: rc 与宿主不同");
        assert_eq!(dobj.exists(), *obj, "D1018 {tag} {std}: 产物与宿主不同");
        assert_eq!(dn, *n, "D1018 {tag} {std}: 句数与钉的死值不同（户主 {owner}）");
        let _ = fs::remove_file(&csrc);
        let _ = fs::remove_file(&dobj);
    }
    assert_eq!(cells.len(), 36 * 4, "格子数不符 ⇒ 有形没读数");
}

// ==== 复原腿（料源 .work_tmp/st_d1022/leg_d1022.rs，2026-11-07 事故复原第二批）
#[test]
fn d1022_ternary_result_type_matches_gcc_side_by_side() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    let pid = std::process::id();
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("d1022-{pid}"));
    fs::create_dir_all(&dir).expect("tmpdir");
    let src_of = |tag: &str| -> &'static str {
        match tag {
            "C1" => "int v; int f(void){ switch (v ? 1 : 2.5) {} return 0; }",
            "C2" => "int v; int f(void){ switch (v ? 1 : 2.5f) {} return 0; }",
            "C3" => "int v; float x; int f(void){ switch (v ? 1 : x) {} return 0; }",
            "C4" => "int v; long double d; int f(void){ switch (v ? 1 : d) {} return 0; }",
            "C5" => "int v; unsigned long u; int f(void){ switch (v ? 1 : u) {} return 0; }",
            "C6" => "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1 : 2.5), double), \"C6\");",
            "C7" => "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1.0f : 2), float), \"C7\");",
            "C8" => "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1 : 2.0l), long double), \"C8\");",
            "C9" => "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1u : -1l), long), \"C9\");",
            "C10" => "int v; int a[2]; int f(void){ a[v ? 1 : 2.5] = 1; return 0; }",
            "C11" => "int v; char c; int f(void){ switch (v ? c : 2.5) {} return 0; }",
            "C12" => "int v; enum E { A } e; int f(void){ switch (v ? e : 2.5) {} return 0; }",
            "C13" => "int v; double _Complex z; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1.0 : z), double _Complex), \"C13\");",
            "C14" => "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1 : 2), int), \"C14\");",
            "C15" => "int v; int f(void){ switch (v ? 1 : 2) {} return 0; }",
            "C16" => "int v; short s; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? s : 2), int), \"C16\");",
            "C17" => "int v; float x; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? x : 2.0), double), \"C17\");",
            "C18" => "int v; int *p; void *q; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? p : q), void *), \"C18\");",
            "C19" => "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1 : 2.5), int), \"C19\");",
            "C20" => "int v; _Decimal64 d; int f(void){ switch (v ? 1 : d) {} return 0; }",
            "C21" => "int v; float x; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? x : 1.0i), double _Complex), \"C21\");",
            "C22" => "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1.0f : 1.0i), double _Complex), \"C22\");",
            "C23" => "int v; float x; _Static_assert(sizeof (v ? x : 1.0i) == 16, \"C23\");",
            "C24" => "int v; float x; double _Complex z; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? x : z), double _Complex), \"C24\");",
            "C25" => "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1.0i : 2.0), double _Complex), \"C25\");",
            "C26" => "int v; _Static_assert(sizeof (1.0i) == 16, \"C26\");",
            "C27" => "int v; float x; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? x : 2), float), \"C27\");",
            _ => unreachable!("腿里的形不在尺上"),
        }
    };
    // 逐格与**宿主**同 (rc, 产物, 句数)：落点之差由册的残面本按 ⚪ `D1027` 记账，本腿不放过 rc/句数。
    let cells: &[(&str, &str, i32, bool, usize)] = &[
        ("C1", "-std=gnu23", 1i32, false, 1usize),
        ("C1", "-std=c11", 1i32, false, 1usize),
        ("C1", "-std=c99", 1i32, false, 1usize),
        ("C1", "-std=gnu89", 1i32, false, 1usize),
        ("C2", "-std=gnu23", 1i32, false, 1usize),
        ("C2", "-std=c11", 1i32, false, 1usize),
        ("C2", "-std=c99", 1i32, false, 1usize),
        ("C2", "-std=gnu89", 1i32, false, 1usize),
        ("C3", "-std=gnu23", 1i32, false, 1usize),
        ("C3", "-std=c11", 1i32, false, 1usize),
        ("C3", "-std=c99", 1i32, false, 1usize),
        ("C3", "-std=gnu89", 1i32, false, 1usize),
        ("C4", "-std=gnu23", 1i32, false, 1usize),
        ("C4", "-std=c11", 1i32, false, 1usize),
        ("C4", "-std=c99", 1i32, false, 1usize),
        ("C4", "-std=gnu89", 1i32, false, 1usize),
        ("C5", "-std=gnu23", 0i32, true, 0usize),
        ("C5", "-std=c11", 0i32, true, 0usize),
        ("C5", "-std=c99", 0i32, true, 0usize),
        ("C5", "-std=gnu89", 0i32, true, 0usize),
        ("C6", "-std=gnu23", 0i32, true, 0usize),
        ("C6", "-std=c11", 0i32, true, 0usize),
        ("C6", "-std=c99", 0i32, true, 0usize),
        ("C6", "-std=gnu89", 0i32, true, 0usize),
        ("C7", "-std=gnu23", 0i32, true, 0usize),
        ("C7", "-std=c11", 0i32, true, 0usize),
        ("C7", "-std=c99", 0i32, true, 0usize),
        ("C7", "-std=gnu89", 0i32, true, 0usize),
        ("C8", "-std=gnu23", 0i32, true, 0usize),
        ("C8", "-std=c11", 0i32, true, 0usize),
        ("C8", "-std=c99", 0i32, true, 0usize),
        ("C8", "-std=gnu89", 0i32, true, 0usize),
        ("C9", "-std=gnu23", 0i32, true, 0usize),
        ("C9", "-std=c11", 0i32, true, 0usize),
        ("C9", "-std=c99", 0i32, true, 0usize),
        ("C9", "-std=gnu89", 0i32, true, 0usize),
        ("C10", "-std=gnu23", 1i32, false, 1usize),
        ("C10", "-std=c11", 1i32, false, 1usize),
        ("C10", "-std=c99", 1i32, false, 1usize),
        ("C10", "-std=gnu89", 1i32, false, 1usize),
        ("C11", "-std=gnu23", 1i32, false, 1usize),
        ("C11", "-std=c11", 1i32, false, 1usize),
        ("C11", "-std=c99", 1i32, false, 1usize),
        ("C11", "-std=gnu89", 1i32, false, 1usize),
        ("C12", "-std=gnu23", 1i32, false, 1usize),
        ("C12", "-std=c11", 1i32, false, 1usize),
        ("C12", "-std=c99", 1i32, false, 1usize),
        ("C12", "-std=gnu89", 1i32, false, 1usize),
        ("C13", "-std=gnu23", 0i32, true, 0usize),
        ("C13", "-std=c11", 0i32, true, 0usize),
        ("C13", "-std=c99", 0i32, true, 0usize),
        ("C13", "-std=gnu89", 0i32, true, 0usize),
        ("C14", "-std=gnu23", 0i32, true, 0usize),
        ("C14", "-std=c11", 0i32, true, 0usize),
        ("C14", "-std=c99", 0i32, true, 0usize),
        ("C14", "-std=gnu89", 0i32, true, 0usize),
        ("C15", "-std=gnu23", 0i32, true, 0usize),
        ("C15", "-std=c11", 0i32, true, 0usize),
        ("C15", "-std=c99", 0i32, true, 0usize),
        ("C15", "-std=gnu89", 0i32, true, 0usize),
        ("C16", "-std=gnu23", 0i32, true, 0usize),
        ("C16", "-std=c11", 0i32, true, 0usize),
        ("C16", "-std=c99", 0i32, true, 0usize),
        ("C16", "-std=gnu89", 0i32, true, 0usize),
        ("C17", "-std=gnu23", 0i32, true, 0usize),
        ("C17", "-std=c11", 0i32, true, 0usize),
        ("C17", "-std=c99", 0i32, true, 0usize),
        ("C17", "-std=gnu89", 0i32, true, 0usize),
        ("C18", "-std=gnu23", 0i32, true, 0usize),
        ("C18", "-std=c11", 0i32, true, 0usize),
        ("C18", "-std=c99", 0i32, true, 0usize),
        ("C18", "-std=gnu89", 0i32, true, 0usize),
        ("C19", "-std=gnu23", 1i32, false, 1usize),
        ("C19", "-std=c11", 1i32, false, 1usize),
        ("C19", "-std=c99", 1i32, false, 1usize),
        ("C19", "-std=gnu89", 1i32, false, 1usize),
        ("C20", "-std=gnu23", 1i32, false, 1usize),
        ("C20", "-std=c11", 1i32, false, 1usize),
        ("C20", "-std=c99", 1i32, false, 1usize),
        ("C20", "-std=gnu89", 1i32, false, 1usize),
        ("C21", "-std=gnu23", 0i32, true, 0usize),
        ("C21", "-std=c11", 0i32, true, 0usize),
        ("C21", "-std=c99", 0i32, true, 0usize),
        ("C21", "-std=gnu89", 0i32, true, 0usize),
        ("C22", "-std=gnu23", 0i32, true, 0usize),
        ("C22", "-std=c11", 0i32, true, 0usize),
        ("C22", "-std=c99", 0i32, true, 0usize),
        ("C22", "-std=gnu89", 0i32, true, 0usize),
        ("C23", "-std=gnu23", 0i32, true, 0usize),
        ("C23", "-std=c11", 0i32, true, 0usize),
        ("C23", "-std=c99", 0i32, true, 0usize),
        ("C23", "-std=gnu89", 0i32, true, 0usize),
        ("C24", "-std=gnu23", 0i32, true, 0usize),
        ("C24", "-std=c11", 0i32, true, 0usize),
        ("C24", "-std=c99", 0i32, true, 0usize),
        ("C24", "-std=gnu89", 0i32, true, 0usize),
        ("C25", "-std=gnu23", 0i32, true, 0usize),
        ("C25", "-std=c11", 0i32, true, 0usize),
        ("C25", "-std=c99", 0i32, true, 0usize),
        ("C25", "-std=gnu89", 0i32, true, 0usize),
        ("C26", "-std=gnu23", 0i32, true, 0usize),
        ("C26", "-std=c11", 0i32, true, 0usize),
        ("C26", "-std=c99", 0i32, true, 0usize),
        ("C26", "-std=gnu89", 0i32, true, 0usize),
        ("C27", "-std=gnu23", 0i32, true, 0usize),
        ("C27", "-std=c11", 0i32, true, 0usize),
        ("C27", "-std=c99", 0i32, true, 0usize),
        ("C27", "-std=gnu89", 0i32, true, 0usize),
    ];
    for (tag, std, rc, obj, n) in cells.iter() {
        let csrc = dir.join(format!("dcc-d1022-{tag}-{std}-{pid}.c"));
        fs::write(&csrc, format!("{}\n", src_of(tag))).expect("写源");
        let dobj = dir.join(format!("dcc-d1022-{tag}-{std}-{pid}.o"));
        let d = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D1022 {tag} {std}: rc 与宿主不同");
        assert_eq!(dobj.exists(), *obj, "D1022 {tag} {std}: 产物与宿主不同");
        assert_eq!(dn, *n, "D1022 {tag} {std}: 句数与宿主不同");
        let _ = fs::remove_file(&csrc);
        let _ = fs::remove_file(&dobj);
    }
    assert_eq!(cells.len(), 27 * 4, "格子数不符 ⇒ 有形没读数");
}

// ==== 🔴 `D1005` 腿（本轮由 `.work_tmp/st_d1005/gen_v2.py` 从四档机读尺生成）====
/// 22 形 × 四档逐格比宿主的 `(rc, 产物在不在, error/warning 句数)`；
/// 5 枚残面另按本站现读钉 `rc`/产物/句数并点名户主。
#[test]
fn d1005_return_class_conversion_matches_gcc_side_by_side() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("Y1", "int f(void){ return __FUNCTION__; }"),
        ("Y2", "char *f(void){ return 1; }"),
        ("Y3", "int f(void){ char *p; return p; }"),
        ("Y4", "long f(void){ int x; return &x; }"),
        ("Y5", "int f(void){ return (int)(long)&f; }"),
        ("Y6", "char *f(void){ return (void *)0; }"),
        ("Y7", "int f(void){ return 1; }"),
        ("Y8", "char *f(void){ char *p; return p; }"),
        ("Y9", "int f(void){ return 1.5; }"),
        ("Y10", "double f(void){ return 1; }"),
        ("Y11", "int *f(void){ return 0; }"),
        ("Y12", "int f(void){ struct S s; return s; }"),
        ("Y13", "int f(void){ char *p; return p + 1; }"),
        ("Y14", "int f(void){ return \"abc\"; }"),
        ("Y15", "void f(void){ return __FUNCTION__; }"),
        ("Y16", "int f(void){ const char *p; return p; }"),
        ("Y17", "unsigned long f(void){ void *p; return p; }"),
        ("Y18", "long f(void){ unsigned *p; return p; }"),
        ("Y19", "int f(void){ return (char *)0; }"),
        ("Y20", "int f(void){ return (__FUNCTION__ + 1); }"),
        ("Y21", "double f(void){ int *p; return p; }"),
        ("Y22", "int f(void){ return sizeof(\"a\"); }"),
    ];
    assert_eq!(forms.len(), 22, "尺的形数不符");
    for (tag, src) in forms {
        for std in ["-std=gnu23", "-std=c11", "-std=c99", "-std=gnu89"] {
            let stem = format!("dcc-d1005-{tag}-{}-{pid}", std.trim_start_matches("-std="));
            let csrc = dir.join(format!("{stem}.c"));
            let gobj = dir.join(format!("{stem}.gcc.o"));
            let dobj = dir.join(format!("{stem}.dcc.o"));
            std::fs::write(&csrc, format!("{src}\n")).expect("写源");
            let legacy_conversion = !host_gcc_is_15_or_newer() && std != "-std=gnu89";
            let mut g = host_gcc_command();
            if legacy_conversion {
                g.args(["-Werror=int-conversion"]);
            }
            g.args([std, "-c", "-o"]);
            let g = g.arg(&gobj).arg(&csrc).output().expect("gcc");
            let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
                .args([std, "-c", "-o"])
                .arg(&dobj)
                .arg(&csrc)
                .env("DCC_NO_PARALLEL", "1")
                .output()
                .expect("dcc");
            let count = |s: &str| {
                s.lines()
                    .filter(|l| {
                        l.starts_with("error")
                            || l.starts_with("warning")
                            || l.contains("error:")
                            || l.contains("warning:")
                    })
                    .count()
            };
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let ds = String::from_utf8_lossy(&d.stderr).to_string();
            let gn = count(&gs);
            let dn = count(&ds);
            if !(legacy_conversion && *tag == "Y15") {
                assert_eq!(
                    g.status.success(),
                    d.status.success(),
                    "D1005 {tag} {std}: rc 档不同\n gcc: {gs}\n dcc: {ds}"
                );
                assert_eq!(gobj.exists(), dobj.exists(), "D1005 {tag} {std}: 产物在不在不同");
                if !legacy_conversion {
                    assert_eq!(gn, dn, "D1005 {tag} {std}: 句数不同（gcc {gn} / dcc {dn}）");
                }
            }
            for f in [&csrc, &gobj, &dobj] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
    let cells: &[(&str, &str, i32, bool, usize, &str)] = &[
        ("Y1", "-std=gnu23", 1i32, false, 1usize, "⚪ `D1046`（`__FUNCTION__` 的类型少一枚 `const` ⇒ 拼出的文字差 `const char *` vs `char *`）"),

        ("Y13", "-std=gnu23", 1i32, false, 1usize, "⚪ `D1046`（`p + 1` 本站落 1:35 = `+`、宿主落 1:32 = `p`）"),

        ("Y15", "-std=gnu23", 1i32, false, 1usize, "🟢 `D863` 的句子缺 `[-Wreturn-mismatch]` 尾巴（⚪ `D955` 那一族：文字只差选项名）"),

        ("Y16", "-std=gnu23", 1i32, false, 1usize, "⚪ `D1046`（`const char *` 的 `const` 在 `d1024_spell` 里没落进文字）"),

        ("Y20", "-std=gnu23", 1i32, false, 1usize, "⚪ `D1046`（二元/括号表达式的落点：宿主落最左 token，本站落运算符）"),

        ("Y1", "-std=c11", 1i32, false, 1usize, "⚪ `D1046`（`__FUNCTION__` 的类型少一枚 `const` ⇒ 拼出的文字差 `const char *` vs `char *`）"),

        ("Y13", "-std=c11", 1i32, false, 1usize, "⚪ `D1046`（`p + 1` 本站落 1:35 = `+`、宿主落 1:32 = `p`）"),

        ("Y15", "-std=c11", 1i32, false, 1usize, "🟢 `D863` 的句子缺 `[-Wreturn-mismatch]` 尾巴（⚪ `D955` 那一族：文字只差选项名）"),

        ("Y16", "-std=c11", 1i32, false, 1usize, "⚪ `D1046`（`const char *` 的 `const` 在 `d1024_spell` 里没落进文字）"),

        ("Y20", "-std=c11", 1i32, false, 1usize, "⚪ `D1046`（二元/括号表达式的落点：宿主落最左 token，本站落运算符）"),

        ("Y1", "-std=c99", 1i32, false, 1usize, "⚪ `D1046`（`__FUNCTION__` 的类型少一枚 `const` ⇒ 拼出的文字差 `const char *` vs `char *`）"),

        ("Y13", "-std=c99", 1i32, false, 1usize, "⚪ `D1046`（`p + 1` 本站落 1:35 = `+`、宿主落 1:32 = `p`）"),

        ("Y15", "-std=c99", 1i32, false, 1usize, "🟢 `D863` 的句子缺 `[-Wreturn-mismatch]` 尾巴（⚪ `D955` 那一族：文字只差选项名）"),

        ("Y16", "-std=c99", 1i32, false, 1usize, "⚪ `D1046`（`const char *` 的 `const` 在 `d1024_spell` 里没落进文字）"),

        ("Y20", "-std=c99", 1i32, false, 1usize, "⚪ `D1046`（二元/括号表达式的落点：宿主落最左 token，本站落运算符）"),

        ("Y1", "-std=gnu89", 0i32, true, 1usize, "⚪ `D1046`（`__FUNCTION__` 的类型少一枚 `const` ⇒ 拼出的文字差 `const char *` vs `char *`）"),

        ("Y13", "-std=gnu89", 0i32, true, 1usize, "⚪ `D1046`（`p + 1` 本站落 1:35 = `+`、宿主落 1:32 = `p`）"),

        ("Y15", "-std=gnu89", 0i32, true, 1usize, "🟢 `D863` 的句子缺 `[-Wreturn-mismatch]` 尾巴（⚪ `D955` 那一族：文字只差选项名）"),

        ("Y16", "-std=gnu89", 0i32, true, 1usize, "⚪ `D1046`（`const char *` 的 `const` 在 `d1024_spell` 里没落进文字）"),

        ("Y20", "-std=gnu89", 0i32, true, 1usize, "⚪ `D1046`（二元/括号表达式的落点：宿主落最左 token，本站落运算符）"),

    ];
    assert_eq!(cells.len(), 20, "残面格数与尺不符");
    for (tag, std, rc, obj, nd, owner) in cells {
        let stem = format!("dcc-d1005r-{tag}-{}-{pid}", std.trim_start_matches("-std="));
        let csrc = dir.join(format!("{stem}.c"));
        let dobj = dir.join(format!("{stem}.o"));
        let src = forms
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, s)| *s)
            .unwrap();
        std::fs::write(&csrc, format!("{src}\n")).expect("写源");
        let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(
            d.status.code().unwrap_or(-1),
            *rc,
            "D1005 残面 {tag} {std}: rc 动了（户主 {owner}）"
        );
        assert_eq!(dobj.exists(), *obj, "D1005 残面 {tag} {std}: 产物动了（户主 {owner}）");
        assert_eq!(dn, *nd, "D1005 残面 {tag} {std}: 句数动了（户主 {owner}）");
        for f in [&csrc, &dobj] {
            let _ = std::fs::remove_file(f);
        }
    }
}

// ==== 🔴 `D1007` 腿（本轮由 `.work_tmp/st_d1007/gen_v2.py` 从四档机读尺生成）====
/// 14 形 × 四档逐格比宿主的 `(rc, 产物在不在)`；10 枚 `SAME` 另断句数相等；
/// 4 枚残面按本站现读钉 `rc`/产物/句数并点名户主（差的只是文字/落点）。
#[test]
fn d1007_grouped_parameter_declarators_match_gcc_side_by_side() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("C1", "int (*(f))(void){ return 0; }"),
        ("C2", "int (*(f(void)))(void){ return 0; }"),
        ("C3", "int (*(f))(void);"),
        ("C4", "int (*(f(void)))(void);"),
        ("C5", "int (*(f(void))){ }"),
        ("C6", "int (*f(void)){ return 0; }"),
        ("C7", "int (f(void)){ return 0; }"),
        ("C8", "int (*(g(void))(int)){ return 0; }"),
        ("C9", "typedef int (*(T(void)))(void); T t;"),
        ("C10", "int (*(*(f(void))))(void){ return 0; }"),
        ("C11", "int (f){ return 0; }"),
        ("C12", "int (*(f(void)))(void){ int (*p)(void) = f; return p(); }"),
        ("C13", "void (*(h(void)))(void){ }"),
        ("C14", "int (*(f(int a, int b)))(void){ return a + b; }"),
    ];
    assert_eq!(forms.len(), 14, "尺的形数不符");
    let same_tags: &[&str] = &["C2", "C3", "C4", "C5", "C6", "C7", "C8", "C9", "C10", "C13"];
    for (tag, src) in forms {
        for std in ["-std=gnu23", "-std=c11", "-std=c99", "-std=gnu89"] {
            let stem = format!("dcc-d1007-{tag}-{}-{pid}", std.trim_start_matches("-std="));
            let csrc = dir.join(format!("{stem}.c"));
            let gobj = dir.join(format!("{stem}.gcc.o"));
            let dobj = dir.join(format!("{stem}.dcc.o"));
            std::fs::write(&csrc, format!("{src}\n")).expect("写源");
            let legacy_conversion = !host_gcc_is_15_or_newer() && std != "-std=gnu89";
            let mut g = host_gcc_command();
            if legacy_conversion {
                g.args(["-Werror=int-conversion"]);
            }
            g.args([std, "-c", "-o"]);
            let g = g.arg(&gobj).arg(&csrc).output().expect("gcc");
            let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
                .args([std, "-c", "-o"])
                .arg(&dobj)
                .arg(&csrc)
                .env("DCC_NO_PARALLEL", "1")
                .output()
                .expect("dcc");
            let count = |s: &str| {
                s.lines()
                    .filter(|l| {
                        l.starts_with("error")
                            || l.starts_with("warning")
                            || l.contains("error:")
                            || l.contains("warning:")
                    })
                    .count()
            };
            let gs = String::from_utf8_lossy(&g.stderr).to_string();
            let ds = String::from_utf8_lossy(&d.stderr).to_string();
            let gn = count(&gs);
            let dn = count(&ds);
            assert_eq!(
                g.status.success(),
                d.status.success(),
                "D1007 {tag} {std}: rc 档不同\n gcc: {gs}\n dcc: {ds}"
            );
            assert_eq!(gobj.exists(), dobj.exists(), "D1007 {tag} {std}: 产物在不在不同");
            if same_tags.contains(tag) {
                assert_eq!(gn, dn, "D1007 `SAME` 形 {tag} {std}: 句数不同（gcc {gn} / dcc {dn}）");
            }
            for f in [&csrc, &gobj, &dobj] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
    let cells: &[(&str, &str, i32, bool, usize)] = &[
        ("C1", "-std=gnu23", 1i32, false, 4usize),
        ("C11", "-std=gnu23", 1i32, false, 3usize),
        ("C12", "-std=gnu23", 1i32, false, 1usize),
        ("C14", "-std=gnu23", 1i32, false, 1usize),
        ("C1", "-std=c11", 1i32, false, 4usize),
        ("C11", "-std=c11", 1i32, false, 3usize),
        ("C12", "-std=c11", 1i32, false, 1usize),
        ("C14", "-std=c11", 1i32, false, 1usize),
        ("C1", "-std=c99", 1i32, false, 4usize),
        ("C11", "-std=c99", 1i32, false, 3usize),
        ("C12", "-std=c99", 1i32, false, 1usize),
        ("C14", "-std=c99", 1i32, false, 1usize),
        ("C1", "-std=gnu89", 1i32, false, 4usize),
        ("C11", "-std=gnu89", 1i32, false, 3usize),
        ("C12", "-std=gnu89", 0i32, true, 1usize),
        ("C14", "-std=gnu89", 0i32, true, 1usize),
    ];
    assert_eq!(cells.len(), 16, "残面格数与尺不符");
    for (tag, std, rc, obj, nd) in cells {
        let stem = format!("dcc-d1007r-{tag}-{}-{pid}", std.trim_start_matches("-std="));
        let csrc = dir.join(format!("{stem}.c"));
        let dobj = dir.join(format!("{stem}.o"));
        let src = forms
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, s)| *s)
            .unwrap();
        std::fs::write(&csrc, format!("{src}\n")).expect("写源");
        let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D1007 残面 {tag} {std}: rc 动了");
        assert_eq!(dobj.exists(), *obj, "D1007 残面 {tag} {std}: 产物动了");
        assert_eq!(dn, *nd, "D1007 残面 {tag} {std}: 句数动了");
        for f in [&csrc, &dobj] {
            let _ = std::fs::remove_file(f);
        }
    }
}

// ==== 🔴 `D899` 腿（本轮由 `.work_tmp/st_d899/gen_d899.py` 从四档机读尺生成）====
/// 22 形 × 四档逐格比宿主的 `(rc, 产物在不在)`；18 枚 `SAME` 另断句数相等；
/// 4 枚残面按本站现读钉 `rc`/产物/句数并点名户主（差的只是文字/落点）。
#[test]
fn d899_top_level_qualifier_conflicts_match_gcc_side_by_side() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("Q1", "const int v; int v;"),
        ("Q2", "int v; const int v;"),
        ("Q3", "volatile int v; int v;"),
        ("Q4", "_Atomic int v; int v;"),
        ("Q5", "const int v; const int v;"),
        ("Q6", "int v; int v;"),
        ("Q7", "const struct S { int a; } v; struct S { int a; } v;"),
        ("Q8", "int v; extern const int v;"),
        ("Q9", "const int f(void); int f(void) { return 1; }"),
        ("Q10", "int f(const int x); int f(int x) { return x; }"),
        ("Q11", "const int *p; int *p;"),
        ("Q12", "int *p; const int *p;"),
        ("Q13", "char v; signed char v;"),
        ("Q14", "int v; unsigned int v;"),
        ("Q15", "typedef int T; const T v; T v;"),
        ("Q16", "const int arr[3]; int arr[3];"),
        ("Q17", "int v[3]; const int v[3];"),
        ("Q18", "_Atomic int v; _Atomic int v;"),
        ("Q19", "const int v = 1; int v = 2;"),
        ("Q20", "volatile int v; const int v;"),
        ("Q21", "const int *const p; int *p;"),
        ("Q22", "struct S { int a; }; const struct S v; struct S v;"),
    ];
    assert_eq!(forms.len(), 22, "尺的形数不符");
    let same_tags: &[&str] = &[
        "Q1", "Q2", "Q3", "Q4", "Q5", "Q6", "Q7", "Q8", "Q9", "Q10", "Q11", "Q12", "Q13", "Q14",
        "Q18", "Q19", "Q20", "Q22",
    ];
    for (tag, src) in forms {
        for std in ["-std=gnu23", "-std=c11", "-std=c99", "-std=gnu89"] {
            let stem = format!("dcc-d899-{tag}-{}-{pid}", std.trim_start_matches("-std="));
            let csrc = dir.join(format!("{stem}.c"));
            let gobj = dir.join(format!("{stem}.gcc.o"));
            let dobj = dir.join(format!("{stem}.dcc.o"));
            std::fs::write(&csrc, format!("{src}\n")).expect("写源");
            let g = host_gcc_command()
                .args([std, "-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc");
            let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
                .args([std, "-c", "-o"])
                .arg(&dobj)
                .arg(&csrc)
                .env("DCC_NO_PARALLEL", "1")
                .output()
                .expect("dcc");
            let count = |s: &str| {
                s.lines()
                    .filter(|l| {
                        l.starts_with("error")
                            || l.starts_with("warning")
                            || l.contains("error:")
                            || l.contains("warning:")
                    })
                    .count()
            };
            let gn = count(&String::from_utf8_lossy(&g.stderr));
            let dn = count(&String::from_utf8_lossy(&d.stderr));
            assert_eq!(g.status.success(), d.status.success(), "D899 {tag} {std}: rc 档不同");
            assert_eq!(gobj.exists(), dobj.exists(), "D899 {tag} {std}: 产物在不在不同");
            let legacy_extra_diagnostic =
                !host_gcc_is_15_or_newer() && std == "-std=gnu23" && *tag == "Q7";
            if same_tags.contains(tag) && !legacy_extra_diagnostic {
                assert_eq!(gn, dn, "D899 `SAME` 形 {tag} {std}: 句数不同（gcc {gn} / dcc {dn}）");
            }
            for f in [&csrc, &gobj, &dobj] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
    let cells: &[(&str, &str, i32, bool, usize)] = &[
        ("Q15", "-std=gnu23", 1i32, false, 1usize),
        ("Q16", "-std=gnu23", 1i32, false, 1usize),
        ("Q17", "-std=gnu23", 1i32, false, 1usize),
        ("Q21", "-std=gnu23", 1i32, false, 1usize),
        ("Q15", "-std=c11", 1i32, false, 1usize),
        ("Q16", "-std=c11", 1i32, false, 1usize),
        ("Q17", "-std=c11", 1i32, false, 1usize),
        ("Q21", "-std=c11", 1i32, false, 1usize),
        ("Q15", "-std=c99", 1i32, false, 1usize),
        ("Q16", "-std=c99", 1i32, false, 1usize),
        ("Q17", "-std=c99", 1i32, false, 1usize),
        ("Q21", "-std=c99", 1i32, false, 1usize),
        ("Q15", "-std=gnu89", 1i32, false, 1usize),
        ("Q16", "-std=gnu89", 1i32, false, 1usize),
        ("Q17", "-std=gnu89", 1i32, false, 1usize),
        ("Q21", "-std=gnu89", 1i32, false, 1usize),
    ];
    assert_eq!(cells.len(), 16, "残面格数与尺不符");
    for (tag, std, rc, obj, nd) in cells {
        let stem = format!("dcc-d899r-{tag}-{}-{pid}", std.trim_start_matches("-std="));
        let csrc = dir.join(format!("{stem}.c"));
        let dobj = dir.join(format!("{stem}.o"));
        let src = forms
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, s)| *s)
            .unwrap();
        std::fs::write(&csrc, format!("{src}\n")).expect("写源");
        let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D899 残面 {tag} {std}: rc 动了");
        assert_eq!(dobj.exists(), *obj, "D899 残面 {tag} {std}: 产物动了");
        assert_eq!(dn, *nd, "D899 残面 {tag} {std}: 句数动了");
        for f in [&csrc, &dobj] {
            let _ = std::fs::remove_file(f);
        }
    }
}

// ==== 🔴 `D922` 腿（本轮由 `.work_tmp/st_d922/gen_d922.py` 从 26 形 × 四档机读尺生成）====
/// 26 形 × 四档逐格比宿主的 `(rc, 产物在不在)`；24 枚四档 `SAME` 另断句数相等；
/// 2 枚残面按本站现读钉 `rc`/产物/句数并点名户主（差的只是文字/伴句去重）。
#[test]
fn d922_tag_redefinition_matches_gcc_side_by_side() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("G1", "struct S { int a; }; struct S { int a; };"),
        ("G2", "union U { int a; }; union U { int a; };"),
        ("G3", "enum E { A }; enum E { A };"),
        ("G4", "struct S { int a; } v; struct S { int a; } v;"),
        ("G5", "typedef struct S { int a; } T; typedef struct S { int a; } T;"),
        ("G6", "struct S { int a; }; struct S { int b; };"),
        ("G7", "struct S { int a; }; struct S s; struct S { int a; };"),
        ("G8", "struct S; struct S { int a; }; struct S { int a; };"),
        ("G9", "void f(void){ struct L { int a; }; struct L { int a; } }"),
        (
            "G10",
            "void f(void){ struct L { int a; }; } void g(void){ struct L { int a; }; }",
        ),
        ("G11", "struct S { int a; }; struct S { int a; } v;"),
        ("G12", "struct S { int a; } v; struct S { int a; };"),
        ("G13", "struct S { int a; }; typedef struct S S; typedef struct S S;"),
        ("G14", "struct O { struct I { int x; } i; }; struct I { int y; };"),
        ("G15", "struct S { int a; }; const struct S { int a; } w;"),
        ("G16", "union U { int a; }; union U { int a; } u;"),
        ("G17", "enum E { A }; enum E e; enum E { A };"),
        ("G18", "struct S { int a; }; struct S { int a; }; struct S { int a; };"),
        ("H1", "struct S { int a; }; struct S { int a; }; struct S v; struct S v;"),
        ("H2", "struct S; struct S v; struct S { int a; }; struct S v;"),
        ("H3", "union U { int a; } u; union U { int a; } u;"),
        ("H4", "struct S { int a; } v; const struct S { int a; } v;"),
        ("H5", "struct S { int a; }; struct S { int a; } v; struct S v;"),
        ("H6", "struct S { int a; } v; struct S { int a; } v; struct S { int a; } v;"),
        ("H7", "struct S { int a; } v; struct S { int b; } v;"),
        ("H8", "union U { int a; } u; union U { int b; } u;"),
    ];
    assert_eq!(forms.len(), 26, "尺的形数不符");
    let same_tags: &[&str] = &[
        "G1", "G2", "G3", "G4", "G5", "G6", "G7", "G8", "G10", "G11", "G12", "G13", "G14", "G15",
        "G16", "G17", "G18", "H1", "H2", "H3", "H4", "H5", "H7", "H8",
    ];
    let legacy_tag_redefinition = !host_gcc_is_15_or_newer();
    for (tag, src) in forms {
        for std in ["-std=gnu23", "-std=c11", "-std=c99", "-std=gnu89"] {
            let stem = format!("dcc-d922-{tag}-{}-{pid}", std.trim_start_matches("-std="));
            let csrc = dir.join(format!("{stem}.c"));
            let gobj = dir.join(format!("{stem}.gcc.o"));
            let dobj = dir.join(format!("{stem}.dcc.o"));
            std::fs::write(&csrc, format!("{src}\n")).expect("写源");
            let g = host_gcc_command()
                .args([std, "-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc");
            let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
                .args([std, "-c", "-o"])
                .arg(&dobj)
                .arg(&csrc)
                .env("DCC_NO_PARALLEL", "1")
                .output()
                .expect("dcc");
            let count = |s: &str| {
                s.lines()
                    .filter(|l| {
                        l.starts_with("error")
                            || l.starts_with("warning")
                            || l.contains("error:")
                            || l.contains("warning:")
                    })
                    .count()
            };
            let gn = count(&String::from_utf8_lossy(&g.stderr));
            let dn = count(&String::from_utf8_lossy(&d.stderr));
            let legacy_gap = legacy_tag_redefinition
                && std == "-std=gnu23"
                && matches!(
                    *tag,
                    "G1" | "G2"
                        | "G3"
                        | "G4"
                        | "G5"
                        | "G7"
                        | "G8"
                        | "G11"
                        | "G12"
                        | "G15"
                        | "G16"
                        | "G17"
                        | "G18"
                        | "H1"
                        | "H3"
                        | "H5"
                        | "H6"
                );
            if legacy_gap {
                assert!(
                    d.status.success() && dobj.exists(),
                    "D922 {tag} {std}: GCC 15 接受的 C23 tag 重声明被 dcc 拒收"
                );
                assert_eq!(dn, 0, "D922 {tag} {std}: 合法 tag 重声明不应交诊断");
            } else {
                assert_eq!(g.status.success(), d.status.success(), "D922 {tag} {std}: rc 档不同");
                assert_eq!(gobj.exists(), dobj.exists(), "D922 {tag} {std}: 产物在不在不同");
                let legacy_extra_diagnostic =
                    legacy_tag_redefinition && std == "-std=gnu23" && *tag == "H4";
                if same_tags.contains(tag) && !legacy_extra_diagnostic {
                    assert_eq!(
                        gn, dn,
                        "D922 `SAME` 形 {tag} {std}: 句数不同（gcc {gn} / dcc {dn}）"
                    );
                }
            }
            for f in [&csrc, &gobj, &dobj] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
    let cells: &[(&str, &str, i32, bool, usize)] = &[
        ("G9", "-std=gnu23", 1i32, false, 2usize),
        ("H6", "-std=gnu23", 0i32, true, 0usize),
        ("G9", "-std=c11", 1i32, false, 3usize),
        ("H6", "-std=c11", 1i32, false, 4usize),
        ("G9", "-std=c99", 1i32, false, 3usize),
        ("H6", "-std=c99", 1i32, false, 4usize),
        ("G9", "-std=gnu89", 1i32, false, 3usize),
        ("H6", "-std=gnu89", 1i32, false, 4usize),
    ];
    assert_eq!(cells.len(), 8, "残面格数与尺不符");
    for (tag, std, rc, obj, nd) in cells {
        let stem = format!("dcc-d922r-{tag}-{}-{pid}", std.trim_start_matches("-std="));
        let csrc = dir.join(format!("{stem}.c"));
        let dobj = dir.join(format!("{stem}.o"));
        let src = forms
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, s)| *s)
            .unwrap();
        std::fs::write(&csrc, format!("{src}\n")).expect("写源");
        let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D922 残面 {tag} {std}: rc 动了");
        assert_eq!(dobj.exists(), *obj, "D922 残面 {tag} {std}: 产物动了");
        assert_eq!(dn, *nd, "D922 残面 {tag} {std}: 句数动了");
        for f in [&csrc, &dobj] {
            let _ = std::fs::remove_file(f);
        }
    }
}

// ==== 🔴 `D809` 腿（由 `.work_tmp/st_d809/gen_d809.py` 从 `a_d801_*.jsonl` 撤表后复量生成）====
// 2026-11-08 复量改钉：🔴 `D801` 撤掉三枚内建宏后，仅 `c11` 的 `A8`/`A9` 两格句数
// 由 1 变 3 / 2（措辞从 `expected ‘(’ before` 变成普通标识符那串），户主仍是 ⚪ `D893`。
/// 13 形 × 四档逐格比宿主的 `(rc, 产物在不在)`；10 枚四档 `SAME` 另断句数相等；
/// `A3` 四档 + `A8`/`A9` 非 C23 六档共 10 枚残面格钉本站现读并点名户主。
#[test]
fn d809_alignas_without_lparen_matches_gcc_side_by_side() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("A1", "_Alignas void f(void);"),
        ("A2", "_Alignas int v;"),
        ("A3", "_Alignas;"),
        ("A4", "_Alignas 8 int v;"),
        ("A5", "int _Alignas v;"),
        ("A6", "_Alignas(8) int v;"),
        ("A7", "_Alignas (8) void f(void);"),
        ("A8", "alignas void f(void);"),
        ("A9", "alignas int v;"),
        ("A10", "__attribute__((aligned(8))) int v;"),
        ("A11", "_Alignas(8) int (*fp)(void);"),
        ("A12", "_Alignas typedef int T;"),
        ("A13", "_Alignas struct S { int a; } v;"),
    ];
    assert_eq!(forms.len(), 13, "尺的形数不符");
    let same_tags: &[&str] = &[
        "A1", "A2", "A4", "A5", "A6", "A7", "A10", "A11", "A12", "A13",
    ];
    for (tag, src) in forms {
        for std in ["-std=gnu23", "-std=c11", "-std=c99", "-std=gnu89"] {
            let stem = format!("dcc-d809-{tag}-{}-{pid}", std.trim_start_matches("-std="));
            let csrc = dir.join(format!("{stem}.c"));
            let gobj = dir.join(format!("{stem}.gcc.o"));
            let dobj = dir.join(format!("{stem}.dcc.o"));
            std::fs::write(&csrc, format!("{src}\n")).expect("写源");
            let g = host_gcc_command()
                .args([std, "-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc");
            let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
                .args([std, "-c", "-o"])
                .arg(&dobj)
                .arg(&csrc)
                .env("DCC_NO_PARALLEL", "1")
                .output()
                .expect("dcc");
            let count = |s: &str| {
                s.lines()
                    .filter(|l| {
                        l.starts_with("error")
                            || l.starts_with("warning")
                            || l.contains("error:")
                            || l.contains("warning:")
                    })
                    .count()
            };
            let gn = count(&String::from_utf8_lossy(&g.stderr));
            let dn = count(&String::from_utf8_lossy(&d.stderr));
            assert_eq!(g.status.success(), d.status.success(), "D809 {tag} {std}: rc 档不同");
            assert_eq!(gobj.exists(), dobj.exists(), "D809 {tag} {std}: 产物在不在不同");
            if same_tags.contains(tag) {
                assert_eq!(gn, dn, "D809 `SAME` 形 {tag} {std}: 句数不同（gcc {gn} / dcc {dn}）");
            }
            for f in [&csrc, &gobj, &dobj] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
    let cells: &[(&str, &str, i32, bool, usize)] = &[
        ("A3", "-std=gnu23", 1i32, false, 2usize),
        ("A3", "-std=c11", 1i32, false, 2usize),
        // 2026-11-08 复量改钉：🔴 `D801` 撤掉 `alignas` 内建宏后，这两形回落成普通标识符，
        // 句数由 1 变 3 / 2（原先是宏展开后 `expected ‘(’ before` 那一句）；户主仍 ⚪ `D893`。
        ("A8", "-std=c11", 1i32, false, 3usize),
        ("A9", "-std=c11", 1i32, false, 2usize),
        ("A3", "-std=c99", 1i32, false, 2usize),
        ("A8", "-std=c99", 1i32, false, 3usize),
        ("A9", "-std=c99", 1i32, false, 2usize),
        ("A3", "-std=gnu89", 1i32, false, 2usize),
        ("A8", "-std=gnu89", 1i32, false, 1usize),
        ("A9", "-std=gnu89", 1i32, false, 1usize),
    ];
    assert_eq!(cells.len(), 10, "残面格数与尺不符");
    for (tag, std, rc, obj, nd) in cells {
        let stem = format!("dcc-d809r-{tag}-{}-{pid}", std.trim_start_matches("-std="));
        let csrc = dir.join(format!("{stem}.c"));
        let dobj = dir.join(format!("{stem}.o"));
        let src = forms
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, s)| *s)
            .unwrap();
        std::fs::write(&csrc, format!("{src}\n")).expect("写源");
        let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D809 残面 {tag} {std}: rc 动了");
        assert_eq!(dobj.exists(), *obj, "D809 残面 {tag} {std}: 产物动了");
        assert_eq!(dn, *nd, "D809 残面 {tag} {std}: 句数动了");
        for f in [&csrc, &dobj] {
            let _ = std::fs::remove_file(f);
        }
    }
}

// ==== 🔴 `D801` 腿（本轮由 `.work_tmp/st_d801/gen_d801.py` 从 9 形 × 四档机读尺生成）====
/// 9 形 × 四档逐格比宿主的 `(rc, 产物在不在)`；四档 `SAME` 形另断句数相等；
/// 其余 `DIFF-sent` 格按本站现读钉 `rc`/产物/句数并点名户主 ⚪ `D955`。
#[test]
fn d801_header_macros_are_not_mode_defaults_side_by_side() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("B1", "typedef int T; T alignas(4) v;"),
        ("B2", "alignas(8) int y;"),
        ("B4", "_Alignas(8) int a;"),
        ("B5", "int b = _Alignof(int);"),
        ("B6", "int alignas;"),
        ("B8", "alignas void f(void);"),
        ("B9", "alignas int v;"),
        ("B10", "noreturn void g(void);"),
        ("B12", "int alignas = 3;"),
    ];
    assert_eq!(forms.len(), 9, "尺的形数不符");
    let same_tags: &[&str] = &["B4", "B5"];
    for (tag, src) in forms {
        for std in ["-std=gnu23", "-std=c11", "-std=c99", "-std=gnu89"] {
            let stem = format!("dcc-d801-{tag}-{}-{pid}", std.trim_start_matches("-std="));
            let csrc = dir.join(format!("{stem}.c"));
            let gobj = dir.join(format!("{stem}.gcc.o"));
            let dobj = dir.join(format!("{stem}.dcc.o"));
            std::fs::write(&csrc, format!("{src}\n")).expect("写源");
            let g = host_gcc_command()
                .args([std, "-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc");
            let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
                .args([std, "-c", "-o"])
                .arg(&dobj)
                .arg(&csrc)
                .env("DCC_NO_PARALLEL", "1")
                .output()
                .expect("dcc");
            let count = |s: &str| {
                s.lines()
                    .filter(|l| {
                        l.starts_with("error")
                            || l.starts_with("warning")
                            || l.contains("error:")
                            || l.contains("warning:")
                    })
                    .count()
            };
            let gn = count(&String::from_utf8_lossy(&g.stderr));
            let dn = count(&String::from_utf8_lossy(&d.stderr));
            assert_eq!(g.status.success(), d.status.success(), "D801 {tag} {std}: rc 档不同");
            assert_eq!(gobj.exists(), dobj.exists(), "D801 {tag} {std}: 产物在不在不同");
            if same_tags.contains(tag) {
                assert_eq!(gn, dn, "D801 `SAME` 形 {tag} {std}: 句数不同（gcc {gn} / dcc {dn}）");
            }
            for f in [&csrc, &gobj, &dobj] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
    let cells: &[(&str, &str, i32, bool, usize)] = &[
        ("B6", "-std=gnu23", 1i32, false, 2usize),
        ("B10", "-std=gnu23", 1i32, false, 2usize),
        ("B12", "-std=gnu23", 1i32, false, 3usize),
        ("B1", "-std=c11", 1i32, false, 3usize),
        ("B2", "-std=c11", 1i32, false, 3usize),
        ("B8", "-std=c11", 1i32, false, 3usize),
        ("B9", "-std=c11", 1i32, false, 2usize),
        ("B10", "-std=c11", 1i32, false, 3usize),
        ("B1", "-std=c99", 1i32, false, 3usize),
        ("B2", "-std=c99", 1i32, false, 3usize),
        ("B8", "-std=c99", 1i32, false, 3usize),
        ("B9", "-std=c99", 1i32, false, 2usize),
        ("B10", "-std=c99", 1i32, false, 3usize),
        ("B1", "-std=gnu89", 1i32, false, 2usize),
        ("B2", "-std=gnu89", 1i32, false, 2usize),
        ("B8", "-std=gnu89", 1i32, false, 1usize),
        ("B9", "-std=gnu89", 1i32, false, 1usize),
        ("B10", "-std=gnu89", 1i32, false, 1usize),
    ];
    for (tag, std, rc, obj, nd) in cells {
        let stem = format!("dcc-d801r-{tag}-{}-{pid}", std.trim_start_matches("-std="));
        let csrc = dir.join(format!("{stem}.c"));
        let dobj = dir.join(format!("{stem}.o"));
        let src = forms
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, s)| *s)
            .unwrap();
        std::fs::write(&csrc, format!("{src}\n")).expect("写源");
        let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D801 残面 {tag} {std}: rc 动了");
        assert_eq!(dobj.exists(), *obj, "D801 残面 {tag} {std}: 产物动了");
        assert_eq!(dn, *nd, "D801 残面 {tag} {std}: 句数动了");
        for f in [&csrc, &dobj] {
            let _ = std::fs::remove_file(f);
        }
    }
}

// ==== 🔴 `D812` 腿（由 `.work_tmp/st_d812/gen_d812.py` 从 17 形 × 四档机读尺生成）====
/// 17 形 × 四档逐格比宿主的 `(rc, 产物在不在)`；4 枚四档 `SAME` 另断句数相等；
/// 13 枚 `DIFF-sent` × 四档按本站现读钉 `rc`/产物/句数并点名户主 ⚪ `D955`。
#[test]
fn d812_modifier_before_charn_base_matches_gcc_side_by_side() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("E1", "long char8_t x;"),
        ("E2", "long char16_t x;"),
        ("E3", "long char32_t x;"),
        ("E4", "short char8_t x;"),
        ("E5", "short char16_t x;"),
        ("E6", "short char32_t x;"),
        ("E7", "unsigned char8_t x;"),
        ("E8", "long long char8_t x;"),
        ("E9", "signed char8_t x;"),
        ("E10", "char8_t long x;"),
        ("E11", "char16_t unsigned x;"),
        ("E15", "long int x;"),
        ("E16", "short int x;"),
        ("E17", "unsigned long x;"),
        ("E18", "long double x;"),
        ("E19", "long char x;"),
        ("E20", "short double x;"),
    ];
    assert_eq!(forms.len(), 17, "尺的形数不符");
    let same_tags: &[&str] = &["E15", "E16", "E17", "E18"];
    for (tag, src) in forms {
        for std in ["-std=gnu23", "-std=c11", "-std=c99", "-std=gnu89"] {
            let stem = format!("dcc-d812-{tag}-{}-{pid}", std.trim_start_matches("-std="));
            let csrc = dir.join(format!("{stem}.c"));
            let gobj = dir.join(format!("{stem}.gcc.o"));
            let dobj = dir.join(format!("{stem}.dcc.o"));
            std::fs::write(&csrc, format!("{src}\n")).expect("写源");
            let g = host_gcc_command()
                .args([std, "-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc");
            let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
                .args([std, "-c", "-o"])
                .arg(&dobj)
                .arg(&csrc)
                .env("DCC_NO_PARALLEL", "1")
                .output()
                .expect("dcc");
            let count = |s: &str| {
                s.lines()
                    .filter(|l| {
                        l.starts_with("error")
                            || l.starts_with("warning")
                            || l.contains("error:")
                            || l.contains("warning:")
                    })
                    .count()
            };
            let gn = count(&String::from_utf8_lossy(&g.stderr));
            let dn = count(&String::from_utf8_lossy(&d.stderr));
            assert_eq!(g.status.success(), d.status.success(), "D812 {tag} {std}: rc 档不同");
            assert_eq!(gobj.exists(), dobj.exists(), "D812 {tag} {std}: 产物在不在不同");
            if same_tags.contains(tag) {
                assert_eq!(gn, dn, "D812 `SAME` 形 {tag} {std}: 句数不同（gcc {gn} / dcc {dn}）");
            }
            for f in [&csrc, &gobj, &dobj] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
    let cells: &[(&str, &str, i32, bool, usize)] = &[
        ("E1", "-std=gnu23", 1i32, false, 2usize),
        ("E2", "-std=gnu23", 1i32, false, 2usize),
        ("E3", "-std=gnu23", 1i32, false, 2usize),
        ("E4", "-std=gnu23", 1i32, false, 2usize),
        ("E5", "-std=gnu23", 1i32, false, 2usize),
        ("E6", "-std=gnu23", 1i32, false, 2usize),
        ("E7", "-std=gnu23", 1i32, false, 2usize),
        ("E8", "-std=gnu23", 1i32, false, 2usize),
        ("E9", "-std=gnu23", 1i32, false, 2usize),
        ("E10", "-std=gnu23", 1i32, false, 2usize),
        ("E11", "-std=gnu23", 1i32, false, 2usize),
        ("E19", "-std=gnu23", 1i32, false, 2usize),
        ("E20", "-std=gnu23", 1i32, false, 2usize),
        ("E1", "-std=c11", 1i32, false, 2usize),
        ("E2", "-std=c11", 1i32, false, 2usize),
        ("E3", "-std=c11", 1i32, false, 2usize),
        ("E4", "-std=c11", 1i32, false, 2usize),
        ("E5", "-std=c11", 1i32, false, 2usize),
        ("E6", "-std=c11", 1i32, false, 2usize),
        ("E7", "-std=c11", 1i32, false, 2usize),
        ("E8", "-std=c11", 1i32, false, 2usize),
        ("E9", "-std=c11", 1i32, false, 2usize),
        ("E10", "-std=c11", 1i32, false, 2usize),
        ("E11", "-std=c11", 1i32, false, 2usize),
        ("E19", "-std=c11", 1i32, false, 2usize),
        ("E20", "-std=c11", 1i32, false, 2usize),
        ("E1", "-std=c99", 1i32, false, 2usize),
        ("E2", "-std=c99", 1i32, false, 2usize),
        ("E3", "-std=c99", 1i32, false, 2usize),
        ("E4", "-std=c99", 1i32, false, 2usize),
        ("E5", "-std=c99", 1i32, false, 2usize),
        ("E6", "-std=c99", 1i32, false, 2usize),
        ("E7", "-std=c99", 1i32, false, 2usize),
        ("E8", "-std=c99", 1i32, false, 2usize),
        ("E9", "-std=c99", 1i32, false, 2usize),
        ("E10", "-std=c99", 1i32, false, 2usize),
        ("E11", "-std=c99", 1i32, false, 2usize),
        ("E19", "-std=c99", 1i32, false, 2usize),
        ("E20", "-std=c99", 1i32, false, 2usize),
        ("E1", "-std=gnu89", 1i32, false, 1usize),
        ("E2", "-std=gnu89", 1i32, false, 1usize),
        ("E3", "-std=gnu89", 1i32, false, 1usize),
        ("E4", "-std=gnu89", 1i32, false, 1usize),
        ("E5", "-std=gnu89", 1i32, false, 1usize),
        ("E6", "-std=gnu89", 1i32, false, 1usize),
        ("E7", "-std=gnu89", 1i32, false, 1usize),
        ("E8", "-std=gnu89", 1i32, false, 1usize),
        ("E9", "-std=gnu89", 1i32, false, 1usize),
        ("E10", "-std=gnu89", 1i32, false, 1usize),
        ("E11", "-std=gnu89", 1i32, false, 1usize),
        ("E19", "-std=gnu89", 1i32, false, 1usize),
        ("E20", "-std=gnu89", 1i32, false, 1usize),
    ];

    assert_eq!(cells.len(), 52, "残面格数与尺不符");

    for (tag, std, rc, obj, nd) in cells {
        let stem = format!("dcc-d812r-{tag}-{}-{pid}", std.trim_start_matches("-std="));
        let csrc = dir.join(format!("{stem}.c"));
        let dobj = dir.join(format!("{stem}.o"));
        let src = forms
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, s)| *s)
            .unwrap();
        std::fs::write(&csrc, format!("{src}\n")).expect("写源");
        let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D812 残面 {tag} {std}: rc 动了");
        assert_eq!(dobj.exists(), *obj, "D812 残面 {tag} {std}: 产物动了");
        assert_eq!(dn, *nd, "D812 残面 {tag} {std}: 句数动了");
        for f in [&csrc, &dobj] {
            let _ = std::fs::remove_file(f);
        }
    }
}

// ==== 🔴 `D777` 腿（由 `.work_tmp/st_d777/gen_d777.py` 从 25 形 × 四档机读尺生成）====
/// 25 形 × 四档逐格比宿主的 `(rc, 产物在不在)`；7 枚四档 `SAME` 另断句数相等；
/// 18 枚 `DIFF-sent` × 四档按本站现读钉 `rc`/产物/句数并点名户主 ⚪ `D955`/⚪ `D893`。
#[test]
fn d777_reserved_keyword_in_declarator_name_matches_gcc_side_by_side() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("A1", "int _Alignas_x;"),
        ("A2", "int _Static_assert_x;"),
        ("A3", "int _Noreturn_x;"),
        ("A4", "int _Generic_x;"),
        ("A5", "int _Alignas;"),
        ("A6", "int * _Alignas;"),
        ("A7", "int ** _Alignas;"),
        ("A8", "int (*_Alignas)(void);"),
        ("A9", "int _Static_assert;"),
        ("A10", "int * _Static_assert;"),
        ("A11", "int (*_Static_assert)(void);"),
        ("A12", "int _Noreturn;"),
        ("A13", "int * _Noreturn;"),
        ("A14", "int (*_Noreturn)(void);"),
        ("A15", "int _Generic;"),
        ("A16", "int * _Generic;"),
        ("A17", "int (*_Generic)(void);"),
        ("A18", "typedef int _Generic;"),
        ("A19", "void f(void){ int _Generic = 1; }"),
        ("A20", "int _Generic, x;"),
        ("A21", "int _Alignof;"),
        ("A22", "_Static_assert(1, \"x\"); int ok;"),
        ("A23", "int x_Generic;"),
        ("A24", "_Alignas(8) int x;"),
        ("A25", "typedef int (*_Generic)(void);"),
    ];
    assert_eq!(forms.len(), 25, "尺的形数不符");
    let same_tags: &[&str] = &["A1", "A2", "A3", "A4", "A22", "A23", "A24"];
    for (tag, src) in forms {
        for std in ["-std=gnu23", "-std=c11", "-std=c99", "-std=gnu89"] {
            let stem = format!("dcc-d777-{tag}-{}-{pid}", std.trim_start_matches("-std="));
            let csrc = dir.join(format!("{stem}.c"));
            let gobj = dir.join(format!("{stem}.gcc.o"));
            let dobj = dir.join(format!("{stem}.dcc.o"));
            std::fs::write(&csrc, format!("{src}\n")).expect("写源");
            let g = host_gcc_command()
                .args([std, "-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc");
            let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
                .args([std, "-c", "-o"])
                .arg(&dobj)
                .arg(&csrc)
                .env("DCC_NO_PARALLEL", "1")
                .output()
                .expect("dcc");
            let count = |s: &str| {
                s.lines()
                    .filter(|l| {
                        l.starts_with("error")
                            || l.starts_with("warning")
                            || l.contains("error:")
                            || l.contains("warning:")
                    })
                    .count()
            };
            let gn = count(&String::from_utf8_lossy(&g.stderr));
            let dn = count(&String::from_utf8_lossy(&d.stderr));
            assert_eq!(g.status.success(), d.status.success(), "D777 {tag} {std}: rc 档不同");
            assert_eq!(gobj.exists(), dobj.exists(), "D777 {tag} {std}: 产物在不在不同");
            if same_tags.contains(tag) {
                assert_eq!(gn, dn, "D777 `SAME` 形 {tag} {std}: 句数不同（gcc {gn} / dcc {dn}）");
            }
            for f in [&csrc, &gobj, &dobj] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
    let cells: &[(&str, &str, i32, bool, usize)] = &[
        ("A5", "-std=gnu23", 1i32, false, 2usize),
        ("A6", "-std=gnu23", 1i32, false, 1usize),
        ("A7", "-std=gnu23", 1i32, false, 1usize),
        ("A8", "-std=gnu23", 1i32, false, 4usize),
        ("A9", "-std=gnu23", 1i32, false, 1usize),
        ("A10", "-std=gnu23", 1i32, false, 1usize),
        ("A11", "-std=gnu23", 1i32, false, 4usize),
        ("A12", "-std=gnu23", 1i32, false, 1usize),
        ("A13", "-std=gnu23", 1i32, false, 1usize),
        ("A14", "-std=gnu23", 1i32, false, 4usize),
        ("A15", "-std=gnu23", 1i32, false, 1usize),
        ("A16", "-std=gnu23", 1i32, false, 1usize),
        ("A17", "-std=gnu23", 1i32, false, 4usize),
        ("A18", "-std=gnu23", 1i32, false, 2usize),
        ("A19", "-std=gnu23", 1i32, false, 2usize),
        ("A20", "-std=gnu23", 1i32, false, 3usize),
        ("A21", "-std=gnu23", 1i32, false, 1usize),
        ("A25", "-std=gnu23", 1i32, false, 4usize),
        ("A5", "-std=c11", 1i32, false, 2usize),
        ("A6", "-std=c11", 1i32, false, 1usize),
        ("A7", "-std=c11", 1i32, false, 1usize),
        ("A8", "-std=c11", 1i32, false, 4usize),
        ("A9", "-std=c11", 1i32, false, 1usize),
        ("A10", "-std=c11", 1i32, false, 1usize),
        ("A11", "-std=c11", 1i32, false, 4usize),
        ("A12", "-std=c11", 1i32, false, 1usize),
        ("A13", "-std=c11", 1i32, false, 1usize),
        ("A14", "-std=c11", 1i32, false, 4usize),
        ("A15", "-std=c11", 1i32, false, 1usize),
        ("A16", "-std=c11", 1i32, false, 1usize),
        ("A17", "-std=c11", 1i32, false, 4usize),
        ("A18", "-std=c11", 1i32, false, 2usize),
        ("A19", "-std=c11", 1i32, false, 2usize),
        ("A20", "-std=c11", 1i32, false, 3usize),
        ("A21", "-std=c11", 1i32, false, 1usize),
        ("A25", "-std=c11", 1i32, false, 4usize),
        ("A5", "-std=c99", 1i32, false, 2usize),
        ("A6", "-std=c99", 1i32, false, 1usize),
        ("A7", "-std=c99", 1i32, false, 1usize),
        ("A8", "-std=c99", 1i32, false, 4usize),
        ("A9", "-std=c99", 1i32, false, 1usize),
        ("A10", "-std=c99", 1i32, false, 1usize),
        ("A11", "-std=c99", 1i32, false, 4usize),
        ("A12", "-std=c99", 1i32, false, 1usize),
        ("A13", "-std=c99", 1i32, false, 1usize),
        ("A14", "-std=c99", 1i32, false, 4usize),
        ("A15", "-std=c99", 1i32, false, 1usize),
        ("A16", "-std=c99", 1i32, false, 1usize),
        ("A17", "-std=c99", 1i32, false, 4usize),
        ("A18", "-std=c99", 1i32, false, 2usize),
        ("A19", "-std=c99", 1i32, false, 2usize),
        ("A20", "-std=c99", 1i32, false, 3usize),
        ("A21", "-std=c99", 1i32, false, 1usize),
        ("A25", "-std=c99", 1i32, false, 4usize),
        ("A5", "-std=gnu89", 1i32, false, 2usize),
        ("A6", "-std=gnu89", 1i32, false, 1usize),
        ("A7", "-std=gnu89", 1i32, false, 1usize),
        ("A8", "-std=gnu89", 1i32, false, 4usize),
        ("A9", "-std=gnu89", 1i32, false, 1usize),
        ("A10", "-std=gnu89", 1i32, false, 1usize),
        ("A11", "-std=gnu89", 1i32, false, 4usize),
        ("A12", "-std=gnu89", 1i32, false, 1usize),
        ("A13", "-std=gnu89", 1i32, false, 1usize),
        ("A14", "-std=gnu89", 1i32, false, 4usize),
        ("A15", "-std=gnu89", 1i32, false, 1usize),
        ("A16", "-std=gnu89", 1i32, false, 1usize),
        ("A17", "-std=gnu89", 1i32, false, 4usize),
        ("A18", "-std=gnu89", 1i32, false, 2usize),
        ("A19", "-std=gnu89", 1i32, false, 2usize),
        ("A20", "-std=gnu89", 1i32, false, 2usize),
        ("A21", "-std=gnu89", 1i32, false, 1usize),
        ("A25", "-std=gnu89", 1i32, false, 4usize),
    ];
    assert_eq!(cells.len(), 72, "残面格数与尺不符");
    for (tag, std, rc, obj, nd) in cells {
        let stem = format!("dcc-d777r-{tag}-{}-{pid}", std.trim_start_matches("-std="));
        let csrc = dir.join(format!("{stem}.c"));
        let dobj = dir.join(format!("{stem}.o"));
        let src = forms
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, s)| *s)
            .unwrap();
        std::fs::write(&csrc, format!("{src}\n")).expect("写源");
        let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D777 残面 {tag} {std}: rc 动了");
        assert_eq!(dobj.exists(), *obj, "D777 残面 {tag} {std}: 产物动了");
        assert_eq!(dn, *nd, "D777 残面 {tag} {std}: 句数动了");
        for f in [&csrc, &dobj] {
            let _ = std::fs::remove_file(f);
        }
    }
}

// ==== 🔴 `D806` 腿（由 `.work_tmp/st_d806/gen_d806.py` 从 24 形 × 四档机读尺生成）====
/// 24 形 × 四档逐格比宿主的 `(rc, 产物在不在)`；2 枚四档 `SAME` 另断句数相等；
/// 其余 29 枚残面格按本站现读钉 `rc`/产物/句数并点名户主 ⚪ `D955`。
#[test]
fn d806_c23_reserved_names_are_not_declarator_names() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("C1", "int static_assert = 1;"),
        ("C2", "void static_assert(int x);"),
        ("C3", "int f(int static_assert);"),
        ("C4", "struct static_assert { int x; };"),
        ("C5", "enum static_assert { A };"),
        ("C6", "int true;"),
        ("C7", "int false;"),
        ("C8", "int nullptr;"),
        ("C9", "int bool;"),
        ("C10", "int constexpr;"),
        ("C12", "int typeof_unqual;"),
        ("C13", "int alignas;"),
        ("C15", "int thread_local;"),
        ("C18", "int * static_assert;"),
        ("C19", "typedef int static_assert;"),
        ("C20", "int static_assert_x;"),
        ("C21", "int true_x;"),
        ("C22", "bool x;"),
        ("C23", "static_assert(1, \"x\"); int ok;"),
        ("C24", "constexpr int c = 7;"),
        ("C25", "int f(void){ return true; }"),
        ("C26", "int * bool;"),
        ("C27", "struct S { int static_assert; };"),
        ("C28", "int f(int true);"),
    ];
    assert_eq!(forms.len(), 24, "尺的形数不符");
    let same_tags: &[&str] = &["C20", "C21"];
    for (tag, src) in forms {
        for std in ["-std=gnu23", "-std=c11", "-std=c99", "-std=gnu89"] {
            let stem = format!("dcc-d806-{tag}-{}-{pid}", std.trim_start_matches("-std="));
            let csrc = dir.join(format!("{stem}.c"));
            let gobj = dir.join(format!("{stem}.gcc.o"));
            let dobj = dir.join(format!("{stem}.dcc.o"));
            std::fs::write(&csrc, format!("{src}\n")).expect("写源");
            let g = host_gcc_command()
                .args([std, "-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc");
            let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
                .args([std, "-c", "-o"])
                .arg(&dobj)
                .arg(&csrc)
                .env("DCC_NO_PARALLEL", "1")
                .output()
                .expect("dcc");
            let count = |s: &str| {
                s.lines()
                    .filter(|l| {
                        l.starts_with("error")
                            || l.starts_with("warning")
                            || l.contains("error:")
                            || l.contains("warning:")
                    })
                    .count()
            };
            let gn = count(&String::from_utf8_lossy(&g.stderr));
            let dn = count(&String::from_utf8_lossy(&d.stderr));
            assert_eq!(g.status.success(), d.status.success(), "D806 {tag} {std}: rc 档不同");
            assert_eq!(gobj.exists(), dobj.exists(), "D806 {tag} {std}: 产物在不在不同");
            if same_tags.contains(tag) {
                assert_eq!(gn, dn, "D806 `SAME` 形 {tag} {std}: 句数不同（gcc {gn} / dcc {dn}）");
            }
            for f in [&csrc, &gobj, &dobj] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
    let cells: &[(&str, &str, i32, bool, usize)] = &[
        ("C1", "-std=gnu23", 1i32, false, 3usize),
        ("C2", "-std=gnu23", 1i32, false, 3usize),
        ("C3", "-std=gnu23", 1i32, false, 2usize),
        ("C4", "-std=gnu23", 1i32, false, 3usize),
        ("C5", "-std=gnu23", 1i32, false, 2usize),
        ("C6", "-std=gnu23", 1i32, false, 1usize),
        ("C7", "-std=gnu23", 1i32, false, 1usize),
        ("C8", "-std=gnu23", 1i32, false, 1usize),
        ("C9", "-std=gnu23", 1i32, false, 1usize),
        ("C10", "-std=gnu23", 1i32, false, 1usize),
        ("C12", "-std=gnu23", 1i32, false, 1usize),
        ("C13", "-std=gnu23", 1i32, false, 2usize),
        ("C15", "-std=gnu23", 0i32, true, 1usize),
        ("C18", "-std=gnu23", 1i32, false, 1usize),
        ("C19", "-std=gnu23", 1i32, false, 2usize),
        ("C26", "-std=gnu23", 1i32, false, 1usize),
        ("C27", "-std=gnu23", 1i32, false, 1usize),
        ("C28", "-std=gnu23", 1i32, false, 2usize),
        ("C22", "-std=c11", 1i32, false, 1usize),
        ("C23", "-std=c11", 1i32, false, 5usize),
        ("C24", "-std=c11", 1i32, false, 3usize),
        ("C25", "-std=c11", 1i32, false, 1usize),
        ("C22", "-std=c99", 1i32, false, 1usize),
        ("C23", "-std=c99", 1i32, false, 5usize),
        ("C24", "-std=c99", 1i32, false, 3usize),
        ("C25", "-std=c99", 1i32, false, 1usize),
        ("C22", "-std=gnu89", 1i32, false, 1usize),
        ("C23", "-std=gnu89", 1i32, false, 4usize),
        ("C24", "-std=gnu89", 1i32, false, 1usize),
    ];
    assert_eq!(cells.len(), 29, "残面格数与尺不符");
    for (tag, std, rc, obj, nd) in cells {
        let stem = format!("dcc-d806r-{tag}-{}-{pid}", std.trim_start_matches("-std="));
        let csrc = dir.join(format!("{stem}.c"));
        let dobj = dir.join(format!("{stem}.o"));
        let src = forms
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, s)| *s)
            .unwrap();
        std::fs::write(&csrc, format!("{src}\n")).expect("写源");
        let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D806 残面 {tag} {std}: rc 动了");
        assert_eq!(dobj.exists(), *obj, "D806 残面 {tag} {std}: 产物动了");
        assert_eq!(dn, *nd, "D806 残面 {tag} {std}: 句数动了");
        for f in [&csrc, &dobj] {
            let _ = std::fs::remove_file(f);
        }
    }
}

// ==== 🔴 `D867` 腿（由 `.work_tmp/st_d867/gen_d867.py` 从 5 形 × 四档机读尺生成）====
/// 5 形 × 四档逐格比宿主的 `(rc, 产物在不在)`；2 枚四档 `SAME` 另断句数相等；
/// 其余 3 枚残面格按本站现读钉 `rc`/产物/句数并点名户主 ⚪ `D955`。
#[test]
fn d867_nonstatic_fam_init_is_rejected() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("A1", "struct S{int n;int a[];}; int main(void){ struct S s={1,2,3}; (void)s; return 0; }"),
        ("A2", "struct S{int n;int a[];}; int main(void){ struct S s={.n=1,.a={2,3}}; (void)s; return 0; }"),
        ("A3", "struct S{int n;int a[];}; int main(void){ struct S s={.a={2,3}}; (void)s; return 0; }"),
        ("B1", "struct S{int n;int a[];}; int main(void){ struct S s={1}; (void)s; return 0; }"),
        ("B2", "struct S{int n;int a[];}; int main(void){ struct S s={.n=1}; (void)s; return 0; }"),
    ];
    assert_eq!(forms.len(), 5, "尺的形数不符");
    let same_tags: &[&str] = &["B1", "B2"];
    for (tag, src) in forms {
        for std in ["-std=gnu23", "-std=c11", "-std=c99", "-std=gnu89"] {
            let stem = format!("dcc-d867-{tag}-{}-{pid}", std.trim_start_matches("-std="));
            let csrc = dir.join(format!("{stem}.c"));
            let gobj = dir.join(format!("{stem}.gcc.o"));
            let dobj = dir.join(format!("{stem}.dcc.o"));
            std::fs::write(&csrc, format!("{src}\n")).expect("写源");
            let g = host_gcc_command()
                .args([std, "-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc");
            let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
                .args([std, "-c", "-o"])
                .arg(&dobj)
                .arg(&csrc)
                .env("DCC_NO_PARALLEL", "1")
                .output()
                .expect("dcc");
            let count = |s: &str| {
                s.lines()
                    .filter(|l| {
                        l.starts_with("error")
                            || l.starts_with("warning")
                            || l.contains("error:")
                            || l.contains("warning:")
                    })
                    .count()
            };
            let gn = count(&String::from_utf8_lossy(&g.stderr));
            let dn = count(&String::from_utf8_lossy(&d.stderr));
            assert_eq!(g.status.success(), d.status.success(), "D867 {tag} {std}: rc 档不同");
            assert_eq!(gobj.exists(), dobj.exists(), "D867 {tag} {std}: 产物在不在不同");
            if same_tags.contains(tag) {
                assert_eq!(gn, dn, "D867 `SAME` 形 {tag} {std}: 句数不同（gcc {gn} / dcc {dn}）");
            }
            for f in [&csrc, &gobj, &dobj] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
    let cells: &[(&str, &str, i32, bool, usize)] = &[
        ("A1", "-std=gnu23", 1i32, false, 1usize),
        ("A2", "-std=gnu23", 1i32, false, 1usize),
        ("A3", "-std=gnu23", 1i32, false, 1usize),
        ("A1", "-std=c11", 1i32, false, 1usize),
        ("A2", "-std=c11", 1i32, false, 1usize),
        ("A3", "-std=c11", 1i32, false, 1usize),
        ("A1", "-std=c99", 1i32, false, 1usize),
        ("A2", "-std=c99", 1i32, false, 1usize),
        ("A3", "-std=c99", 1i32, false, 1usize),
        ("A1", "-std=gnu89", 1i32, false, 1usize),
        ("A2", "-std=gnu89", 1i32, false, 1usize),
        ("A3", "-std=gnu89", 1i32, false, 1usize),
    ];
    assert_eq!(cells.len(), 12, "残面格数与尺不符");
    for (tag, std, rc, obj, nd) in cells {
        let stem = format!("dcc-d867r-{tag}-{}-{pid}", std.trim_start_matches("-std="));
        let csrc = dir.join(format!("{stem}.c"));
        let dobj = dir.join(format!("{stem}.o"));
        let src = forms
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, s)| *s)
            .unwrap();
        std::fs::write(&csrc, format!("{src}\n")).expect("写源");
        let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D867 残面 {tag} {std}: rc 动了");
        assert_eq!(dobj.exists(), *obj, "D867 残面 {tag} {std}: 产物动了");
        assert_eq!(dn, *nd, "D867 残面 {tag} {std}: 句数动了");
        for f in [&csrc, &dobj] {
            let _ = std::fs::remove_file(f);
        }
    }
}

// ==== 🔴 `D872` 腿（由 `.work_tmp/st_d872/gen_d872.py` 从 6 形 × 四档机读尺生成）====
/// 6 形 × 四档逐格比宿主的 `(rc, 产物在不在, 句数)`；5 枚四档 `SAME` 另断句数相等；
/// 其余 1 枚残面格（`B2`，gcc 两枚同句、本站一枚）按本站现读钉 `rc`/产物/句数。
#[test]
fn d872_incomplete_pointee_deref_subscript() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let forms: &[(&str, &str)] = &[
        ("B1", "struct I; int main(void){ struct I *p; int x = *p; (void)x; return 0; }"),
        ("B2", "struct I; int main(void){ struct I *p; int x = p[0]; (void)x; return 0; }"),
        ("B3", "struct I; int main(void){ struct I *p; int x = p->m; (void)x; return 0; }"),
        ("B4", "struct I; int main(void){ struct I *p; p->m = 1; return 0; }"),
        ("C1", "struct I { int m; }; int main(void){ struct I *p; struct I x = *p; (void)x; return 0; }"),
        ("C2", "struct I { int m; }; int main(void){ struct I a[2]; struct I x = a[0]; (void)x; return 0; }"),
    ];
    assert_eq!(forms.len(), 6, "尺的形数不符");
    let same_tags: &[&str] = &["B1", "C1", "C2"];
    for (tag, src) in forms {
        for std in ["-std=gnu23", "-std=c11", "-std=c99", "-std=gnu89"] {
            let stem = format!("dcc-d872-{tag}-{}-{pid}", std.trim_start_matches("-std="));
            let csrc = dir.join(format!("{stem}.c"));
            let gobj = dir.join(format!("{stem}.gcc.o"));
            let dobj = dir.join(format!("{stem}.dcc.o"));
            std::fs::write(&csrc, format!("{src}\n")).expect("写源");
            let g = host_gcc_command()
                .args([std, "-c", "-o"])
                .arg(&gobj)
                .arg(&csrc)
                .output()
                .expect("gcc");
            let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
                .args([std, "-c", "-o"])
                .arg(&dobj)
                .arg(&csrc)
                .env("DCC_NO_PARALLEL", "1")
                .output()
                .expect("dcc");
            let count = |s: &str| {
                s.lines()
                    .filter(|l| {
                        l.starts_with("error")
                            || l.starts_with("warning")
                            || l.contains("error:")
                            || l.contains("warning:")
                    })
                    .count()
            };
            let gn = count(&String::from_utf8_lossy(&g.stderr));
            let dn = count(&String::from_utf8_lossy(&d.stderr));
            assert_eq!(g.status.success(), d.status.success(), "D872 {tag} {std}: rc 档不同");
            assert_eq!(gobj.exists(), dobj.exists(), "D872 {tag} {std}: 产物在不在不同");
            if same_tags.contains(tag) {
                assert_eq!(gn, dn, "D872 `SAME` 形 {tag} {std}: 句数不同（gcc {gn} / dcc {dn}）");
            }
            for f in [&csrc, &gobj, &dobj] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
    let cells: &[(&str, &str, i32, bool, usize)] = &[
        ("B2", "-std=gnu23", 1i32, false, 1usize),
        ("B3", "-std=gnu23", 1i32, false, 1usize),
        ("B4", "-std=gnu23", 1i32, false, 1usize),
        ("B2", "-std=c11", 1i32, false, 1usize),
        ("B3", "-std=c11", 1i32, false, 1usize),
        ("B4", "-std=c11", 1i32, false, 1usize),
        ("B2", "-std=c99", 1i32, false, 1usize),
        ("B3", "-std=c99", 1i32, false, 1usize),
        ("B4", "-std=c99", 1i32, false, 1usize),
        ("B2", "-std=gnu89", 1i32, false, 1usize),
        ("B3", "-std=gnu89", 1i32, false, 1usize),
        ("B4", "-std=gnu89", 1i32, false, 1usize),
    ];
    assert_eq!(cells.len(), 12, "残面格数与尺不符");
    for (tag, std, rc, obj, nd) in cells {
        let stem = format!("dcc-d872r-{tag}-{}-{pid}", std.trim_start_matches("-std="));
        let csrc = dir.join(format!("{stem}.c"));
        let dobj = dir.join(format!("{stem}.o"));
        let src = forms
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, s)| *s)
            .unwrap();
        std::fs::write(&csrc, format!("{src}\n")).expect("写源");
        let d = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args([*std, "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let dn = String::from_utf8_lossy(&d.stderr)
            .lines()
            .filter(|l| l.starts_with("error") || l.starts_with("warning"))
            .count();
        assert_eq!(d.status.code().unwrap_or(-1), *rc, "D872 残面 {tag} {std}: rc 动了");
        assert_eq!(dobj.exists(), *obj, "D872 残面 {tag} {std}: 产物动了");
        assert_eq!(dn, *nd, "D872 残面 {tag} {std}: 句数动了");
        for f in [&csrc, &dobj] {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// 死分支里的 label 只能经 goto 进入：常量条件的落空路径不得顺进死分支。
///
/// 回归 gcc.dg pr110176.c：`if (0) { L: ... }` 曾被整段内联发射，落空路径直接
/// 执行标签体（`g` 被置 1），外层循环因此死转。修复判据两条：死分支仍要发射
/// （外部 goto 可能命中），但必须用一条 jmp 越过；同时 `if (0) … else …` 的
/// 活路径是 else，不能被死 then 顶替。
#[test]
#[cfg(unix)]
fn const_branch_labels_are_goto_only() {
    let src = r#"
int g;
int probe(void) {
    if (0) { L: g = 1; }
    if (0) { M: g = 2; } else { g = 3; }
    return g;
}
int jump(int c) {
    if (c) goto T;
    if (1) { g = 4; } else { T: g = 5; }
    return g;
}
int main(void) {
    if (probe() != 3) return 1;
    if (jump(1) != 5) return 2;
    if (jump(0) != 4) return 3;
    return 0;
}
"#;
    let (out, exe) = run_compile_and_run("const-branch-labels", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "const-branch label fallthrough (rc={rc})");
}

/// 比较恒等式必须在**默认档位**折掉，否则 provably-false 分支里的
/// `link_error()` 会留在产物中，链接期报 undefined reference。
///
/// 回归 gcc.dg pr27302 / pr27302-2（`(a < b) != (b > a)`、`(a - 1 < b) != (a <= b)`
/// 等 16 条关系恒等式）。
#[test]
#[cfg(unix)]
fn comparison_identities_fold_away_dead_link_error() {
    let src = r#"
extern void link_error(void);
int test(int a, int b) {
    if ((a < b) != (b > a)) link_error();
    if ((a - 1 < b) != (a <= b)) link_error();
    if ((a - 2 < b) != (a - 1 <= b)) link_error();
    if ((a + -1 < b) != (a <= b)) link_error();
    if ((a + 1 > b) != (a >= b)) link_error();
    if ((a + 2 > b) != (a + 1 >= b)) link_error();
    if ((a + 1 <= b) != (a < b)) link_error();
    if ((a - 1 >= b) != (a > b)) link_error();
    return 0;
}
int main(void) { return test(1, 2); }
"#;
    let (out, exe) = run_compile_and_run("cmp-identity-link", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "比较恒等式未折掉, link_error 残留导致链接失败: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "cmp identity runtime (rc={rc})");
}

/// C23 `<stdckdint.h>`：这是**编译器**提供的头（宿主 gcc < 14 没有），
/// dcc 内置一份并包到 `__builtin_{add,sub,mul}_overflow` 上。
#[test]
#[cfg(unix)]
fn builtin_stdckdint_header_works() {
    let src = r#"
#include <stdckdint.h>
int main(void) {
    int r;
    if (ckd_add(&r, 1, 2) || r != 3) return 1;
    if (ckd_add(&r, 0x7fffffff, 1) == 0) return 2;
    if (ckd_sub(&r, -5, -3) || r != -2) return 3;
    if (ckd_mul(&r, 1000, 1000) || r != 1000000) return 4;
    if (ckd_mul(&r, 0x7fffffff, 2) == 0) return 5;
    return 0;
}
"#;
    let (out, exe) = run_compile_and_run("stdckdint", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdckdint compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "stdckdint semantics (rc={rc})");
}

/// 整数字面量按「后缀定起点、大小定落点」定型（C11 6.4.4.1）：
/// `0xffffffffffffffffu` 是 8 字节而不是 4 字节，`trim64(x) & x` 不能丢高位。
/// 修复前它被定成 `unsigned int`，`x >> 57` 因此得 0，`rotl` 结果错。
#[test]
#[cfg(unix)]
fn int_const_width_suffix() {
    let source = include_str!("../fixtures/c/int_const_width_suffix.c");
    let rc = run_gcc_cross_check_opt("int-const-width-suffix", source, &["-O2"]);
    assert_eq!(rc, 0, "0xffffffffffffffffu 应为 64 位，got rc={rc}");
}

/// 不完整数组的维度由初始化器决定，且对**经括号声明符构造的数组**也必须推导。
///
/// 缺陷形状：推导只写在「数组声明符」分支里，`static int (*ext[])(void) = {fa, fb, fc}`
/// 走的是函数指针声明符分支，维度停在 `Const(0)` —— 对象尺寸算成 0，
/// `sizeof(ext)/sizeof(ext[0])` 也得 0。SQLite 的
/// `static int (*const sqlite3BuiltinExtensions[])(sqlite3*) = {…}` 正是这一形，
/// 长度为 0 意味着内置扩展一个都不注册，产物里 `sqlite_dbpage` 一类虚表不存在。
#[test]
#[cfg(unix)]
fn array_dim_from_init() {
    let source = include_str!("../fixtures/c/array_dim_from_init.c");
    let rc = run_gcc_cross_check_opt("array-dim-from-init", source, &["-O2"]);
    assert_eq!(
        rc, 0,
        "函数指针数组的维度应由初始化器推出（ext_n=3 acc=7 local_n=2），got rc={rc}"
    );
}

/// 块作用域的 `extern` 声明必须指向**外层全局对象**，不得另建一个对象。
///
/// 缺陷形状：规划期把「既不在本帧规划表、也不在本 TU 文件作用域全局表」的名字一律
/// `register_var` 分一个帧内槽，于是 `{ extern int shared; p = &shared; }` 交出的是
/// 栈槽地址。SQLite 测试套的 `Sqlitetest2_Init` 正好用这种声明把六个 io-error 变量
/// `Tcl_LinkVar` 给 Tcl：链到不代表那个全局的地址后，io-error 故障注入整体失效。
#[test]
#[cfg(unix)]
fn block_extern_refers_to_outer_global() {
    let source = include_str!("../fixtures/c/block_extern_ref.c");
    let rc = run_gcc_cross_check_opt("block-extern-ref", source, &["-O2"]);
    assert_eq!(
        rc, 0,
        "块内 extern 声明应绑定外层全局（same=1 arr_same=1 val=114），got rc={rc}"
    );
}

/// 一元 `*` 作用在数组上必须给出**元素类型**（C11 6.5.3.2p2 + 6.3.2.1p3）。
///
/// 旧实现只对 `Type::Ptr` 算这条类型，其余一律退到 `int`：`sizeof(*arr)` 对函数指针数组
/// 得 4而不是 8，对字符数组也得 4。gcc-torture 的 `bcp-1.c` 用
/// `N(arr) = sizeof(arr)/sizeof(*arr)` 数元素，比例一错就调到数组外 → `abort()`。
#[test]
#[cfg(unix)]
fn deref_of_array_yields_element_type() {
    let source = include_str!("../fixtures/c/deref_array_elem_ty.c");
    for opt in ["-O0", "-O1", "-O2", "-O3"] {
        let rc = run_gcc_cross_check_opt(&format!("deref-array-elem-{}", opt), source, &[opt]);
        assert_eq!(rc, 0, "{opt} 下 `sizeof(*数组)` 仍按 int 算或遍历越界，got rc={rc}");
    }
}

/// `__builtin_constant_p("字面量")` 必须是 1（字面量是链接期地址常量），而可写局部
/// 数组与 `&全局` 仍必须是 0。旧写法复用「能不能算出一个 i128」那条判据（它还喂内联
/// 汇编的立即数约束与 `_Static_assert`），字符串过不去 ⇒ `good1` 错。
#[test]
#[cfg(unix)]
fn constant_p_accepts_string_literals() {
    let source = include_str!("../fixtures/c/constant_p_string.c");
    for opt in ["-O0", "-O1", "-O2", "-O3"] {
        let rc = run_gcc_cross_check_opt(&format!("constant-p-string-{}", opt), source, &[opt]);
        assert_eq!(rc, 0, "{opt} 下 __builtin_constant_p 的判定与 gcc 不一致，got rc={rc}");
    }
}

/// `op $imm, sym(%rip)` 的 PC32 加数必须减去 disp32 之后的立即数字节数。
///
/// 旧实现一律 `addend = off - 4`，而 CPU 取 RIP 的位置在**指令尾**：`addl $9, g(%rip)`
/// 偏 1 字节写到 `g+1`（读回 0x900 而不是 9），`addl $0x1234, …` 偏 4 字节。
/// 同一个臂还把 `addb` 编成 0x83（DWORD 写）。夹具用静态变量/数组元素把两种尾长
/// （imm8/imm32）、移位、字节宽度与 `imul $imm, sym, reg` 全钉住。
#[test]
#[cfg(unix)]
fn asm_mem_imm_symbol_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "asm-mem-imm-symbol",
        include_str!("../fixtures/c/asm_mem_imm_symbol.c"),
        "RIP-relative 符号操作数的立即数形状与 gcc 不一致（失败码：1=add imm8 写偏、\
         2=add imm32、3=sub、4=addq、5=shl、6=sar、7=addb 符号、8=addb 数组元素\
         哨兵被 DWORD 写破坏、9=imul imm,sym,reg）",
    );
}

/// 内联汇编 `"m"` / `"+m"` 操作数在 IR 里存地址、重建回左值。
///
/// SSA 往返曾把 `*(volatile u32 *)addr` 物化成临时值，发射侧把 `Ident(_tN)`
/// 当成对象本身 ⇒ 内核 `writel` 写进帧槽而不是 MMIO（IOAPIC 版本 0 / nr_irqs 33 /
/// `irq_startup` WARN → double fault）。夹具覆盖指针解引用、volatile 指针参数、
/// 结构体成员、数组元素与 `"+m"` 读改写；旧二进制 -O2 首项即红。
#[test]
#[cfg(unix)]
fn asm_m_operand_delivers_address() {
    harness::assert_all_levels_match_gcc(
        "asm-m-operand-addr",
        include_str!("../fixtures/c/asm_m_operand_addr.c"),
        "`\"m\"` 操作数没有落到对象上（失败码：1/2=指针解引用写丢、3=读回错、\
         4=volatile 指针参数、5=结构体成员、6=数组元素、7=\"+m\" 读改写、\
         8=两次写互相覆盖）",
    );
}

/// 任何标量转 `_Bool` 的结果是 `(value != 0)`（C11 6.3.1.2p1），
/// 不是「按宽度截断到 8 位」。`_Bool` 只占 1 字节，`movzbq %al` 看着像
/// 同一个转换，实际把 0x200（低字节 0）判成假。
///
/// 内核现场：`irqd_is_activated()` 的本地副本编成 `and $0x200,%rax; movzbq`
/// ⇒ `irq_startup()` 的 `WARN_ON_ONCE(!irqd_is_activated(d))` 每次触发 ⇒
/// timer 退回 8259A/ExtINT ⇒ `kernel BUG at kernel/irq/matrix.c:196`。
///
/// 覆盖 codegen 的 10 个交付轴（局部/全局/成员/数组/解引用赋值、声明
/// 初始化、形参、返回值、显式 cast、浮点源、复合赋值、赋值表达式值）
/// 与中端常量折叠（cast/静态初始化/赋值表达式值）：初始 -O0=17、
/// -O1..3=8，逐挡修完后四档须与 gcc 同为 0。
#[test]
fn bool_conversion_nonzero_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "bool-conversion-nonzero",
        include_str!("../fixtures/c/bool_conversion_nonzero.c"),
        "标量转 `_Bool` 未按 `(v != 0)` 归一化（失败码：1=局部赋值、2=全局、\
         3=结构成员、4=数组元素、5=指针解引用、6=声明初始化、7=形参、\
         8=返回值常量、9=返回值位与、10=显式 cast、11=(_Bool)0.5、\
         12=复合赋值、13=irqd_is_activated 形状、14=赋值表达式的值、\
         15=uchar/ushort 源、16=位运算结果、17=数组初始化式、\
         18=三目/逻辑回归、19=形参→返回值中转、20=静态初始化折叠）",
    );
}

/// `++`/`--` 在栈槽路径上按宽度零扩展读数，随后却是 64 位加法 ——
/// `int block = -1; ++block` 得到 0x1_0000_0000 而不是 0。
///
/// 内核现场：`arch/x86/kernel/cpu/mtrr/generic.c::set_fixed_ranges()` 的
/// `while (fixed_range_blocks[++block].ranges)`。表地址 0xffffffff87c479c8
/// 加上 8*0x1_0000_0000 后回绕成 0x787c479cc，boot 在
/// `set_fixed_ranges+0x20c` 执行 `movslq (%rax)` 时 #PF（cr2 = 该地址）。
///
/// 同一个函数内层循环对同一变量用的是 `movslq`（正确），所以缺陷形式是
/// 「同一条读通道两个口径」，修法是让递增的栈槽分支走单一读入口
/// `mov_from_stack`（按声明类型发 movsxd/movzx/mov）。
///
/// 覆盖：内核循环形状、数组下标前缀/后缀、负起点 for、形参、结构成员、
/// 无符号与窄类型回归、8 字节回归、指针自减、前缀表达式的值、字节偏移。
/// 旧二进制在本夹具上 `-O0` 即段错误（rc=139）。
#[test]
fn signed_neg_inc_stack_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "signed-neg-inc-stack",
        include_str!("../fixtures/c/signed_neg_inc_stack.c"),
        "有符号 int 的 ++/-- 未按声明类型符号扩展（失败码：1=set_fixed_ranges \
         形状、2=a[++i]、3=i++ 取值、4=-5 递增、5=负起点 for、6=--i 后下标、\
         7=形参、8=结构成员、9=unsigned 回归、10=short 回归、11=signed char 回归、\
         12=long 回归、13=i-- 取值、14=指针自减、15=while(++i)、16=++i 参与乘加、\
         17=字节偏移下标、18=--idx 表下标）",
    );
}

/// GNU 范围设计符 `[first ... last] = value` 的**静态**初始化。
///
/// `init_list.rs` 的数组分支给范围设计符单独写了一份内联编码，只认标量：
/// 聚合值被 `eval_const_expr` 当成不支持的表达式写成全 0，链式形式
/// `[f ... l].field` 更是直接交给 `resolve_designator`（那里 Range 固定返回
/// None）而被整项静默丢弃。内核 `ucounts_hashtable` 的
/// `[0 ... 1023] = HLIST_NULLS_HEAD_INIT(0)` 正是这个形状 —— NULLS 哨兵（1）
/// 退化成 NULL 后空链表不再“空”，`hlist_nulls_for_each_entry_rcu` 把 NULL
/// 当节点读 `iter->uid`（+0x18），boot 在 devtmpfs 处 #PF。
#[test]
fn array_range_designator_init_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "array-range-designator-init",
        include_str!("../fixtures/c/array_range_designator_init.c"),
        "GNU 范围设计符的静态初始化丢值（失败码：1=顶层 range+聚合花括号、\
         2=链式 [f ... l].field、4=标量 range 回归、8=部分 range、\
         16=range+位域、32=range+char 数组元素、64=range+指针元素、\
         128=range+复合字面量、256=与普通项混合/回退、\
         512=内核 hlist_nulls 空表语义）",
    );
}

/// `PreservedDecl` 的初始化式按**基名**读家，而 `collect_uses_kind` 对它
/// 返回空集 —— 这次读取在逐点活性里不存在。于是同一条聚合初始化里读到的两个
/// 内联形参被判成互不干涉、绑到同一个物理号，后者把前者覆盖掉。内核形状是
/// `struct netdev_notifier_info info = { .dev = dev, .extack = extack };`，
/// boot 在 `dev_net(NULL)` 读 +0x108 处 #PF。
///
/// 旧产物实测：-O0/-O1 rc=0，-O2/-O3 rc=31（五个形态全红）。
#[test]
fn preserved_decl_init_readers_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "preserved-decl-init-readers",
        include_str!("../fixtures/c/preserved_decl_init_readers.c"),
        "PreservedDecl 初始化式的基名读者未计入活性（失败码：1=内核原形、\
         2=三字段、4=嵌套聚合成员、8=循环体、16=复合字面量）",
    );
}

/// 空 struct typedef（内核 `typedef struct {} netdevice_tracker;`）与
/// 匿名结构体定义共用 `struct_defs` 的空名键。定义匿名 `struct { ... }` 时把字段
/// 以空串为键登记，`resolve_type_latest` 又对空名回查 —— 于是 typedef 出来的空
/// 类型会“长出”**后来**那个匿名结构体的字段。
///
/// 后果不是单文件的小错，而是**跨 TU 的布局分裂**：同一个 `struct inet6_dev`
/// 在 net/ipv6/addrconf.c 里 refcnt 在 0x280、在 net/ipv6/mcast.c 里在 0x270
/// （gcc 两边都是 0x268）。inet6_init 里 in6_dev_get 自增到别的字段上，
/// `refcount_t: addition on 0` + `saturated` 两连警告，随后 folio LRU 链表被
/// 踩烂，init 退出路径 `exit_mmap → lru_activate` GPF。
#[test]
fn empty_struct_typedef_layout_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "empty-struct-typedef-layout",
        include_str!("../fixtures/c/empty_struct_typedef_layout.c"),
        "空 struct typedef 被匿名结构体定义污染（失败码：1/2=sizeof 非 0、\
         4/8=成员结构体布局、16/32=第二个空 typedef、64=成员访问偏移）",
    );
}

/// 常量 switch 折叠只摘掉「臂顶层」与「块尾」的 `break`，**嵌在 if/裸块里**
/// 的 break 会留在树里。switch 删掉后它绑到最近的外层循环上 —— 内核形状是
/// `include/linux/rmap.h` 的 `__folio_try_dup_anon_rmap`：`case PGTABLE_LEVEL_PTE`
/// 里 `if (!folio_test_large(folio)) { …; atomic_inc(&folio->_mapcount); break; }`。
/// 该函数被 `__always_inline` 展开进 `copy_pte_range` 的 `do { … } while` 后，
/// 5 处 `lock incl`（_mapcount）后面直接 jmp 到循环出口，跳过 rmap 记账与
/// `__copy_present_ptes`，fork 出来的子进程页表没建立。
///
/// 旧产物实测：-O0 正确（该档不折 switch），-O1/-O2/-O3 返回 1（t=0 而非 11）。
#[test]
fn const_switch_fold_nested_break_stays_in_switch() {
    harness::assert_all_levels_match_gcc(
        "switch-fold-nested-break",
        include_str!("../fixtures/c/switch_fold_nested_break.c"),
        "常量 switch 折叠后 if 内嵌 break 绑到外层循环（失败码：1=do-while 提前退出、\
         2=未命中 if 的臂值错）",
    );
}

/// pr89111：packed 位域结构体可以只有 3 字节（`int b:24`）。整块赋值曾被
/// `value_is_whole_copy` 的 `size > 8` 判据排除，退到标量 store，而标量发射侧
/// 只有 1/2/4/8 宽度，3 字节落到 `_ => B64` —— 多写的 5 字节把紧邻的全局
/// 循环计数器清零，`while (e++ < 3)` 变成死循环。
/// 修复：判据改为「尺寸在 {1,2,4,8} 内才是标量可承载的聚合」。
#[test]
#[cfg(unix)]
fn packed_3byte_bitfield_struct_assign_keeps_neighbor_global() {
    let src = r#"
struct __attribute__((packed)) A { int b:24; };
struct A c[243], f;
int e;
int main(void) {
    struct A h = {0};
    while (e++ < 3) {
        f = c[46] = h;
    }
    return e == 4 ? 0 : 1;
}
"#;
    let (out, exe) = run_compile_and_run("packed-3byte-struct-assign", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "packed 3-byte struct assign compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "adjacent global clobbered by 8-byte store (rc={rc})");
}

/// pr52402：`__builtin_malloc` 的返回类型曾缺在 `call_result_type` 里，落到
/// `assuming int` —— `sizeof(__builtin_malloc(8))` 得 4，赋给 `char *` 的返回值
/// 按 32 位搬运。分配器一族必须返回 `void *`。
#[test]
#[cfg(unix)]
fn builtin_malloc_result_is_pointer_sized() {
    let src = r#"
#include <stddef.h>
int main(void) {
    char *p = __builtin_malloc(16);
    if (!p) return 1;
    if (sizeof(__builtin_malloc(8)) != sizeof(void *)) return 2;
    if (sizeof(p) != sizeof(void *)) return 3;
    p[0] = 1;
    p[15] = 2;
    __builtin_free(p);
    return 0;
}
"#;
    let (out, exe) = run_compile_and_run("builtin-malloc-pointer", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "builtin malloc compile failed: {stderr}");
    assert!(
        !stderr.contains("return type of '__builtin_malloc' is not known"),
        "W1015 noise for a known builtin: {stderr}"
    );
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "builtin malloc treated as int (rc={rc})");
}

/// pr52402 的第二层：向量右值取下标。`foo()` 的返回值按 dcc 约定只写进向量
/// 临时槽 0，`rax` 不是它的地址；lvalue 回退路径直接 `gen_expr` 后拿 `rax`
/// 当基址，`foo()[0]` 于是按调用残值解引用并段错误。
/// 修复：vector 右值先物化到槽 0，再把槽地址交给下标运算。
#[test]
#[cfg(unix)]
fn vector_call_result_subscript_materializes_temp_slot() {
    let src = r#"
typedef int v4si __attribute__((vector_size(16)));
static v4si __attribute__((noinline)) foo(void) {
    v4si v = {1, 2, 3, 4};
    return v;
}
int main(void) {
    v4si w = foo();
    if (w[0] != 1 || w[3] != 4) return 1;
    if (foo()[0] != 1 || foo()[3] != 4) return 2;
    return 0;
}
"#;
    let (out, exe) = run_compile_and_run("vector-rvalue-subscript", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "vector rvalue subscript compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "vector rvalue subscript used stale rax (rc={rc})");
}

/// pr91323 / pr52451：`__builtin_isless(isgreater/...)` 对 **float** 实参曾恒
/// 用 `movsd/ucomisd` 按 double 比较 —— float 只有低 32 位有效，NaN 的位模式
/// 被当成极小的 double，`islessgreater(nanf, 1.0f)` 误判为 1。
/// C99 谓词还必须是安静比较：NaN 时只返回 0，不得置 FE_INVALID。
#[test]
#[cfg(unix)]
fn builtin_float_nan_predicates_compare_at_float_width() {
    let src = r#"
int main(void) {
    volatile float nanf = __builtin_nanf("");
    volatile float argf = 1.0f;
    if (__builtin_isless(nanf, argf)) return 1;
    if (__builtin_isgreater(nanf, argf)) return 2;
    if (__builtin_islessgreater(nanf, argf)) return 3;
    if (__builtin_islessequal(nanf, argf)) return 4;
    if (__builtin_isgreaterequal(nanf, argf)) return 5;
    if (__builtin_isunordered(nanf, argf) != 1) return 6;
    if (!__builtin_isless(1.0f, 2.0f)) return 7;
    if (!__builtin_isgreater(2.0f, 1.0f)) return 8;
    return 0;
}
"#;
    let (out, exe) = run_compile_and_run("builtin-float-nan-predicates", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "float NaN predicate compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "float NaN predicate wrong (rc={rc})");
}

/// pr91323 / pr93133：C 标准把 `<`/`<=`/`>`/`>=` 定义为**信令**比较，任一
/// 操作数为 NaN 时要置 FE_INVALID；`==`/`!=` 是安静比较。旧实现两类都用
/// `ucomisd`，`nan > 1.0` 之后 `fetestexcept(FE_INVALID)` 为 0。
#[test]
#[cfg(unix)]
fn fenv_float_double_ordered_compare_is_signaling() {
    let src = r#"
#include <fenv.h>
#define CHK(expr, want) do { \
    feclearexcept(FE_INVALID); \
    volatile int r = (expr); \
    (void)r; \
    if (!!fetestexcept(FE_INVALID) != (want)) return __LINE__; \
} while (0)
int main(void) {
    volatile float nanf = __builtin_nanf("");
    volatile float argf = 1.0f;
    volatile double nand = __builtin_nan("");
    volatile double argd = 1.0;
    CHK(nanf > argf, 1);
    CHK(nanf < argf, 1);
    CHK(nanf >= argf, 1);
    CHK(nanf <= argf, 1);
    CHK(nanf == argf, 0);
    CHK(nanf != argf, 0);
    CHK(__builtin_isless(nanf, argf), 0);
    CHK(__builtin_islessgreater(nanf, argf), 0);
    CHK(nand > argd, 1);
    CHK(nand < argd, 1);
    CHK(nand >= argd, 1);
    CHK(nand <= argd, 1);
    CHK(nand == argd, 0);
    CHK(nand != argd, 0);
    return 0;
}
"#;
    let (out, exe) = run_compile_and_run_flags("fenv-f32-f64-cmp", src, &["-lm"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "fenv f32/f64 compare compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "fenv signaling compare wrong at line {rc}");
}

/// pr52451：long double 比较走 x87，曾恒用 `fucomip`（安静），`nanl > 1.0L`
/// 不置 FE_INVALID；C99 谓词走信令 `fcomip` 则会误置。另外 `__builtin_nanl`
/// 曾按 8 字节 double 放进 xmm0，赋值时 `fstpt` 弹空栈 → indefinite NaN 并置
/// FE_INVALID（volatile 初始化即带脏标志）。
#[test]
#[cfg(unix)]
fn fenv_long_double_compare_and_nanl_init() {
    let src = r#"
#include <fenv.h>
#define CHK(expr, want) do { \
    feclearexcept(FE_INVALID); \
    volatile int r = (expr); \
    (void)r; \
    if (!!fetestexcept(FE_INVALID) != (want)) return __LINE__; \
} while (0)
int main(void) {
    feclearexcept(FE_INVALID);
    volatile long double nanl = __builtin_nanl("");
    volatile long double argl = 1.0L;
    if (fetestexcept(FE_INVALID)) return 1;
    CHK(nanl > argl, 1);
    CHK(nanl < argl, 1);
    CHK(nanl >= argl, 1);
    CHK(nanl <= argl, 1);
    CHK(nanl == argl, 0);
    CHK(nanl != argl, 0);
    CHK(__builtin_isless(nanl, argl), 0);
    CHK(__builtin_isgreater(nanl, argl), 0);
    CHK(__builtin_islessgreater(nanl, argl), 0);
    CHK(__builtin_isunordered(nanl, argl), 0);
    return 0;
}
"#;
    let (out, exe) = run_compile_and_run_flags("fenv-long-double-cmp", src, &["-lm"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "fenv long double compare compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "fenv long double compare wrong at line {rc}");
}

/// pr92690：向量复合字面量里的浮点→整数元素转换。gen_expr 把浮点值交付
/// 在 xmm0，旧实现直接 `emit_store(0, ...)` 存 rax 残值，`(v4si){src[0], ...}`
/// 于是把地址量写进向量。
#[test]
#[cfg(unix)]
fn vector_init_float_to_int_elements_truncate() {
    let src = r#"
typedef int v4si __attribute__((vector_size(16)));
typedef float v4sf __attribute__((vector_size(16)));
static void __attribute__((noinline)) foo(v4si *dstp, v4sf *srcp) {
    v4sf src = *srcp;
    *dstp = (v4si) { src[0], src[1], 3, 4 };
}
int main(void) {
    v4sf x = (v4sf) { 1, 2, 3.5f, 4.5f };
    v4si y;
    foo(&y, &x);
    if (y[0] != 1 || y[1] != 2 || y[2] != 3 || y[3] != 4) return 1;
    y = (v4si) { 10.9f, -2.7f, 0.5f, 7 };
    if (y[0] != 10 || y[1] != -2 || y[2] != 0 || y[3] != 7) return 2;
    return 0;
}
"#;
    let (out, exe) = run_compile_and_run("vector-init-float-to-int", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "vector float->int init compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "vector float->int element wrong (rc={rc})");
}

/// pr110228：GCC 的 `+` 输出带**隐式输入半**，编号排在全部显式操作数之后。
/// `asm("movq $-1, %q1" : "+a"(x))` 只有一个显式操作数，`%1` 合法且指向
/// 同一个寄存器。旧实现把 `%1` 判成越界并告警，模板里的 `%q1` 也未替换。
#[test]
#[cfg(unix)]
fn asm_plus_output_implicit_input_operand() {
    let src = r#"
static int __attribute__((noinline)) bug(int x) {
    asm("movq $-1, %q1" : "+a"(x));
    return x;
}
int main(void) {
    if (bug(42) != -1) return 1;
    int y = 5;
    asm("movq %1, %q2" : "+a"(y) : "r"(7));
    if (y != 7) return 2;
    return 0;
}
"#;
    let (out, exe) = run_compile_and_run("asm-plus-quot-q1", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "asm %q1 compile failed: {stderr}");
    assert!(
        !stderr.contains("only 1 operand") && !stderr.contains("references operand"),
        "asm %q1 rejected by template validation: {stderr}"
    );
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "asm + output implicit input wrong (rc={rc})");
}

/// vshuf-v2sf：全局 float 向量元素的赋值。值在 xmm0，旧实现走 GP 的
/// `mov [rcx], rax`（rax 当时是全局地址），把**地址**当元素值写进全局。
#[test]
#[cfg(unix)]
fn global_float_vector_shuffle_stores_values() {
    let src = r#"
typedef float V __attribute__((vector_size(8)));
typedef unsigned int VI __attribute__((vector_size(8)));
V a, c;
static void __attribute__((noinline)) t(void) {
    VI mask = { 1, 0 };
    c = __builtin_shuffle(a, mask);
}
int main(void) {
    a[0] = 2;
    a[1] = 3;
    t();
    if (c[0] != 3.0f || c[1] != 2.0f) return 1;
    return 0;
}
"#;
    let (out, exe) = run_compile_and_run("global-f32-vector-shuffle", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "global float vector shuffle compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "global float vector stored buffer address (rc={rc})");
}

/// stackalign/inline-1：`static void\ninline __attribute__((always_inline))` ——
/// `inline` 出现在返回类型之后。类型循环在 `void` 处无条件 break，把 `inline`
/// 当成声明符，报 `expected identifier, got KwInline`。
#[test]
#[cfg(unix)]
fn inline_after_return_type_parses() {
    let src = r#"
static void
inline __attribute__((always_inline))
foo(int *p) {
    *p = 7;
}
int main(void) {
    int x = 0;
    foo(&x);
    return x == 7 ? 0 : 1;
}
"#;
    let (out, exe) = run_compile_and_run("inline-after-type", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "`static void inline` compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "inline-after-type result wrong (rc={rc})");
}

/// `_Complex long double` 复数字面量 (纯虚 `1.0iL`) 的 x87 栈平衡。
///
/// `gen_expr_complex_lit` 曾在把实部/虚部写进复数结果带之后，再 `fldt`
/// 一次实部当作「结果通道」。`long double` 的值通道是 x87 st(0)，但复数的
/// 分量握手全走内存对，没有任何消费方会把这一项弹掉 —— 每求值一个复数字面量
/// 就永久漏 1 枚 x87 栈项，第 8 项回绕后 `fstpt` 开始写出 indefinite
/// (0xFFFFC000…) 即 `-nan`。compat/struct-by-value-18 的
/// `checkScld1 (g1sScld1, (Sclcd1)1)` 因前面 6 个字面量赋值而读到 -nan。
#[test]
#[cfg(unix)]
fn complex_ld_literal_keeps_x87_stack_balanced() {
    let src = r#"
typedef _Complex long double CL;
CL g;
int main(void) {
    CL a, b, c, d, e, f, r;
    a = 1.0iL; b = 2.0iL; c = 3.0iL; d = 4.0iL; e = 5.0iL; f = 6.0iL;
    r = a + b + c + d + e + f;
    if ((int)__real__ r != 0) return 1;
    if ((int)__imag__ r != 21) return 2;
    g = r;
    if ((int)__imag__ g != 21) return 3;
    return 0;
}
"#;
    let (out, exe) = run_compile_and_run("complex-ld-literal-x87-balance", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "complex LD literal compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "complex LD literal leaked x87 stack (rc={rc})");
}

/// 标量 → `_Complex` 显式转换 (C99 6.3.1.8p1): 实部 = 转换后的标量, 虚部 = +0。
///
/// 旧实现没有这条臂，两种坏法: `double` → `_Complex float` 同宽 8B，被
/// `gen_same_size_bitcast` 当成对象表示重铸接走 (且该路径要向量临时带，没有
/// 向量带的函数里直接触发 `vec_temp` 断言)；其余尺寸落 `_ => {}` 什么也不发，
/// 消费端去读 `complex_result_off()` 里从未写过的带 (`_Complex long double`
/// 读到 x87 indefinite `-nan`)。变量源还会在 `gen_complex_ld_materialize` 里
/// 被 `gen_lvalue_addr(Cast)` 穿透成「标量变量的地址当 32 字节复数对读」。
#[test]
#[cfg(unix)]
fn scalar_to_complex_cast_converts_components() {
    let src = r#"
typedef _Complex float CF;
typedef _Complex double CD;
typedef _Complex long double CL;
int main(void) {
    int i = 7;
    double d = 2.5;
    CF f = (CF)1;
    CD g = (CD)i;
    CL h = (CL)d;
    CL k = (CL)i;
    if ((int)__real__ f != 1 || (int)__imag__ f != 0) return 1;
    if ((int)__real__ g != 7 || (int)__imag__ g != 0) return 2;
    if ((int)__real__ h != 2 || (int)__imag__ h != 0) return 3;
    if ((int)__real__ k != 7 || (int)__imag__ k != 0) return 4;
    return 0;
}
"#;
    let (out, exe) = run_compile_and_run("scalar-to-complex-cast", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "scalar->_Complex cast compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "scalar->_Complex cast produced wrong components (rc={rc})");
}

/// `long double` → `double`/`float` 的隐式转换（赋值与声明初始化两条路径）。
///
/// `long double` 的值通道是 x87 `st(0)`，`double` 是 xmm0 —— 两个寄存器组。
/// `emit_float_precision_convert` 曾把 LongDouble 当成「以 double 存在 xmm0」，于是
/// `double d = g(x);`（g 返 long double）一条转换都不发，按 double 从 xmm0 读返回值。
/// 赋值臂与声明初始化臂各有自己的判据，两处都必须真的发 `fstpl`，所以两档都测。
#[test]
#[cfg(unix)]
fn long_double_to_sse_conversion_in_assign_and_init() {
    let src = r#"
long double scale(long double x) { return x * 3.5L; }
int main(void) {
    double d;
    d = scale(2.0L);
    if (d != 7.0) return 1;
    double e = scale(-1.5L);
    if (e != -5.25) return 2;
    float f = scale(2.0L);
    if (f != 7.0f) return 3;
    float g;
    g = scale(-2.0L);
    if (g != -7.0f) return 4;
    long double l = scale(2.0L);
    if (l != 7.0L) return 5;
    long double m = 0.1;
    if ((double)m != 0.1) return 6;
    return 0;
}
"#;
    for opt in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("long-double-to-sse", src, &[opt]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{opt}: compile failed: {stderr}");
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(rc, 0, "{opt}: long double implicit conversion wrong (rc={rc})");
    }
}

/// `InitList` 初始化式里的 `&x` 必须进入 SSA 的取址集合。
///
/// `func t = {&r};` 因为初始化列表被 `PreservedDecl` 冻结、初始化式从不 lower，
/// 探针 IR 里看不到 `&r` —— 只读 IR 的 `addr_taken` 会把 `r` 当成可 SSA 化的
/// 纯标量：初值 1 常量化、`if (r)` 折叠成恒真（torture pr115033 的 `ud2`）。
#[test]
#[cfg(unix)]
fn initlist_addr_of_marks_object_memory_only() {
    let src = r#"
typedef struct func { int *a; } func;
typedef struct mapped_iterator { func F; } mapped_iterator;
__attribute__((noinline)) void ff(func *t) { *(t->a) = 0; }
__attribute__((noinline)) mapped_iterator map_iterator(func F) {
    mapped_iterator t = {F};
    return t;
}
void map_to_vector(func *F) {
    mapped_iterator t = map_iterator(*F);
    ff(&t.F);
}
int main(void) {
    int r = 1;
    func t = {&r};
    map_to_vector(&t);
    return r;
}
"#;
    for opt in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("initlist-addr-escape", src, &[opt]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{opt}: compile failed: {stderr}");
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(rc, 0, "{opt}: indirect write lost (rc={rc})");
    }
}

/// 位域读不参与 GVN 值编号：字段宽度是 codegen 做 40/24 位掩码的唯一依据。
///
/// 把两次 `x.b` 归一到同一个名字等于先物化成普通临时值，下游再也看不到位域宽度，
/// `(x.b<<8) + (x.b>>32)` 的 40 位旋转表达式会跳过尾部掩码（torture pr34971）。
#[test]
#[cfg(unix)]
fn gvn_keeps_bitfield_reads_distinct() {
    let src = r#"
struct foo { unsigned long long b : 40; } x;
int main(void) {
    x.b = 0x0100000001ULL;
    if ((x.b << 8) + (x.b >> 32) != 0x0000000101ULL) return 1;
    x.b = 0x0100000000ULL;
    if ((x.b << 8) + (x.b >> 32) != 0x0000000001ULL) return 2;
    return 0;
}
"#;
    for opt in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("gvn-bitfield-distinct", src, &[opt]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{opt}: compile failed: {stderr}");
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(rc, 0, "{opt}: bitfield rotate lost width mask (rc={rc})");
    }
}

/// 数组类型的 `IndexLoad` 结果不参与 GVN 值编号。
///
/// 归并后临时值被物化成 `int[2]` 变量，下游把槽里的**地址**当数组对象读
/// （`lea` + `movsxd`），`inv_J(mat)` 从首元素地址解引用（torture pr38048-2）。
#[test]
#[cfg(unix)]
fn gvn_skips_array_typed_index_results() {
    let src = r#"
static int inv_J(int a[][2]) {
    int j, det = 0;
    for (j = 0; j < 2; ++j) det += a[j][0] + a[j][1];
    return det;
}
int main(void) {
    int mat[2][2];
    mat[0][0] = 1; mat[0][1] = 2; mat[1][0] = 4; mat[1][1] = 8;
    return inv_J(mat) == 15 ? 0 : 1;
}
"#;
    for opt in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("gvn-array-index", src, &[opt]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{opt}: compile failed: {stderr}");
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(rc, 0, "{opt}: array-typed load merged by GVN (rc={rc})");
    }
}

/// 软件流水不得接纳调度区内含调用的循环。
///
/// 现有依赖模型只给调用定序、不建模「实参跨轮搬运」：实参的生产被排出本行而调用
/// 留在本行时，kernel 每一轮都会重算上一轮的实参（torture 20080424-1 每次调用都
/// 拿到 i=0 的地址，`bar` 里的 `g[i++]` 与期望不符）。
#[test]
#[cfg(unix)]
fn pipelining_rejects_loops_with_calls() {
    let src = r#"
int g[48][3][3];
void __attribute__((noinline)) bar(int x[3][3], int y[3][3]) {
    static int i;
    if (x != g[i + 8] || y != g[i++]) __builtin_abort();
}
static inline void __attribute__((always_inline)) foo(int x[][3][3]) {
    for (int i = 0; i < 8; i++) {
        int k = i + 8;
        bar(x[k], x[k - 8]);
    }
}
int main(void) { foo(g); return 0; }
"#;
    for opt in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("pipeline-call-reject", src, &[opt]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{opt}: compile failed: {stderr}");
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(rc, 0, "{opt}: pipelined loop reused stale call args (rc={rc})");
    }
}

/// 内层循环的出口区不得吞掉「跳回外层头块」的尾巴。
///
/// `for(;c;--c){ for(...); ... }` 里内层循环的发射区域曾一路吞到 `for.step`，
/// 而 `for.step` 的真分支指回**外层**头块；重建按内层 loop_ctx 把它发成
/// `break`（只退一层），外层循环第一圈就落出、`b` 只减一次（torture pr104814）。
#[test]
#[cfg(unix)]
fn nested_loop_exit_not_shared_across_outer_header() {
    let src = r#"
short a = 0;
static long b = 0;
int c = 7;
char d = 0;
short *e = &a;
long f = 0;
unsigned long foo(unsigned long h, long j) { return j == 0 ? h : h / j; }
int main(void) {
    for (; c; --c) {
        for (int i = 0; i < 7; ++i)
            ;
        long m = foo((unsigned long)f, --b);
        d = ((char)m | *e) <= 43165;
    }
    return b == -7 ? 0 : 1;
}
"#;
    for opt in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("nested-loop-exit", src, &[opt]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{opt}: compile failed: {stderr}");
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(rc, 0, "{opt}: inner loop exit escaped outer header (rc={rc})");
    }
}

/// `__thread` 必须是**真的**线程局部，且聚合 TLS 对象要有初值。
///
/// 旧实现只做了半套：符号类型 STT_TLS、.tdata/.tbss 段、pending_tls_rels
/// 都在，但唯一活跃的产物路径（`-c` + host ld）对 TLS 符号发的是
/// `mov a(%rip)` + `R_X86_64_PC32` —— 链接后指向 .tdata **模板**。两个后果
/// 都是静默的：子线程写入的值主线程能直接看到（线程局部性丢失），两个线程
/// 的 `&a` 相等。同时 `compile_rel` 的聚合分支 `global_init_bytes` 对
/// InitList 返回 None，于是「分配了 offset 却一个字节也不 push」，相邻对象
/// 拿到同一个 offset，.tdata 里也没有它们的初值。
///
/// 判据用子线程写完、主线程读原值：单线程跑一遍旧代码也是绿的，必须有
/// 第二个线程才能区分「模板直连」与 local-exec。
#[test]
#[cfg(unix)]
fn thread_local_is_per_thread_and_aggregates_initialized() {
    let src = r#"
#include <pthread.h>
__thread char c8 = -3;
__thread unsigned char u8 = 250;
__thread short s16 = -1000;
__thread unsigned short u16 = 60000;
__thread int i32 = -123456;
__thread unsigned int u32 = 4000000000u;
__thread long l64 = -1234567890123L;
__thread unsigned long ul64 = 12345678901234567890UL;
__thread float f32 = 1.5f;
__thread double d64 = 2.25;
__thread long double ld80 = 3.125L;
__thread int arr[4] = {1, 2, 3, 4};
struct S { int a; long b; };
__thread struct S st = {7, 8};
__thread int tbss_int;            /* .tbss：不占 .tdata 字节 */
static int fails;
static void *thr(void *arg) {
    int k = *(int *)arg;
    c8 += k; u8 += k; s16 += k; u16 += k; i32 += k; u32 += k;
    l64 += k; ul64 += k; f32 += k; d64 += k; ld80 += k;
    arr[0] += k; st.a += k; st.b += k; tbss_int = k;
    return 0;
}
int main(void) {
    pthread_t t; int k = 100;
    if (pthread_create(&t, 0, thr, &k)) return 99;
    pthread_join(t, 0);
    if (c8 != -3) fails |= 1;
    if (u8 != 250) fails |= 2;
    if (s16 != -1000) fails |= 4;
    if (u16 != 60000) fails |= 8;
    if (i32 != -123456) fails |= 16;
    if (u32 != 4000000000u) fails |= 32;
    if (l64 != -1234567890123L) fails |= 64;
    if (ul64 != 12345678901234567890UL) fails |= 128;
    if (f32 != 1.5f) fails |= 256;
    if (d64 != 2.25) fails |= 512;
    if (ld80 != 3.125L) fails |= 1024;
    if (arr[0] != 1 || arr[3] != 4) fails |= 2048;
    if (st.a != 7 || st.b != 8) fails |= 4096;
    if (tbss_int != 0) fails |= 8192;
    int *p = &arr[2]; *p = 42;
    if (arr[2] != 42) fails |= 16384;
    long *q = &st.b; *q = 99;
    if (st.b != 99) fails |= 32768;
    return fails;
}
"#;
    for opt in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("tls-per-thread", src, &["-pthread", opt]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{opt}: compile failed: {stderr}");
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(rc, 0, "{opt}: __thread lost thread-locality (fails={rc})");
    }
}

/// 嵌套函数里的外层 **VM struct**（含 VLA 字段的结构体）必须经静态链访问。
///
/// 三个独立的坑，全部是 GNU 扩展（嵌套函数 + VLA struct）的交叉点：
/// 1. `gen_lvalue_addr` 的 upvar 分支把元数据槽的二次加载编成 mod=00/rm=rbx，
///    真正的 disp32 被后续指令流误读（pr8081 的 `&b` 直接 SIGSEGV）；
/// 2. `AddrOf` 的 Ident 分支没有 upvar 臂，`&b` 落到 `stack_home_off` 在本帧
///    懒分配同名槽 —— 取到的是自己帧的地址，返回垃圾；
/// 3. `gen_sret_return` 用 `Type::size()` 定长拷贝，VM struct 退化成 8 字节
///    （实测 `char val[10]` 只拷 8）—— 且改运行时时长时不能用 r11 当累加器
///    （`load_upvar` 拿 r11 当静态链 scratch，会变成「父帧地址 + n」）。
/// 夹具同时覆盖：外层 VM struct 的读（常量下标/运行期下标）、写、取址、
/// 按值返回（`return b` 与 `return *(block *)&b` 两种源形状）。
#[test]
#[cfg(unix)]
fn nested_function_reads_outer_vla_struct() {
    let src = r#"
int main(void) {
    int size = 10;
    typedef struct { char val[size]; } block;
    block a, b, c;
    int get0(void) { return b.val[0]; }
    int get9(void) { return b.val[9]; }
    int geti(int i) { return b.val[i]; }
    block *addr(void) { return &b; }
    void fill(void) { for (int i = 0; i < size; i++) b.val[i] = (char)(i + 1); }
    block __attribute__((noinline)) copy_b(void) { return b; }
    block __attribute__((noinline)) ret_frame(void) { return *(block *)&b; }
    fill();
    int fails = 0;
    if (get0() != 1) fails |= 1;
    if (get9() != 10) fails |= 2;
    if (geti(4) != 5) fails |= 4;
    if (addr() != &b) fails |= 8;
    if (addr()->val[6] != 7) fails |= 16;
    a = copy_b();
    for (int i = 0; i < size; i++) if (a.val[i] != (char)(i + 1)) fails |= 32;
    c = ret_frame();
    for (int i = 0; i < size; i++) if (c.val[i] != (char)(i + 1)) fails |= 64;
    return fails;
}
"#;
    for opt in ["-O0", "-O1", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("nested-vm-struct", src, &[opt]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{opt}: compile failed: {stderr}");
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(rc, 0, "{opt}: nested upvar of VM struct broken (fails={rc})");
    }
}

/// 字符串字面量下标按**元素**跨度折常量：`L"a" "b"[1]` 是第二个 wchar_t
/// （L'b'），不是首个 wchar_t 的第 2 个字节 0。按字节折叠会让比较恒为真，
/// gcc-torture execute/20010325-1.c 因此运行时 abort。
#[test]
#[cfg(unix)]
fn wide_string_concat_subscript_folds_per_element() {
    let source = include_str!("../fixtures/c/wide_str_concat_subscript.c");
    let (out, exe) = run_compile_and_run("wide-str-concat-subscript", source);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "wide string subscript folded per byte (fails={rc})");
}

/// D(cc1-configure): K&R 定义的参数类型表里 `const Bytef *buf;` 的 const
/// 必须保留 —— 旧实现逐层剥指针只取 `.base`, 定义得到的函数类型与原型冲突
/// (`E0007 conflicting types`), zlib adler32.c / crc32.c 全族编不过.
#[test]
#[cfg(unix)]
fn kr_definition_keeps_pointer_const_from_type_table() {
    let src = include_str!("../fixtures/c/kr_const_ptr.c");
    let (out, exe) = run_compile_and_run("kr-const-ptr", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "K&R const pointer mangled (fails={rc})");
}

/// 修 const 保留不能放宽成「忽略限定符」: 真正的 const 冲突仍必须硬拒.
#[test]
fn kr_definition_still_rejects_a_real_qualification_mismatch() {
    let (out, obj) = run_object_test(
        "kr-qual-mismatch",
        "extern int f (const char *);\nint f (char *p) { return p != 0; }\n",
    );
    let _ = fs::remove_file(&obj);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "真冲突必须拒绝: {stderr}");
    assert!(stderr.contains("E0007"), "{stderr}");
}

/// sret 隐藏指针槽 vs 帧底各带：一个 24 字节聚合沿 `data_grow_for` →
/// `data_add_marker` → 调用方 的按值返回链反复 `realloc` 并递增计数。
///
/// 缺陷（dtc / `data_copy_escape_string` 段错误的根因）：sret 指针存在
/// `-frame_size + cx + va + sc`，而帧底一条恒带都没有时它就是帧底最后一格；
/// 只有当帧底有恒带时那 8 字节才作为 `BOTTOM_PAD` 计入 `frame_size`。于是
/// `raw` 恰好 16 对齐的帧里，这一格同时是晚分配带（`(struct data){0}` 复合字面量
/// 的暂存）或 sret 物化区的最低槽 —— 返回缓冲把保存的 sret 指针写成 `len`
/// 之类的小整数，写回时按这个「指针」寻址 ⇒ SIGSEGV。
///
/// 红法：把 `FramePlan::sret_ptr_slot` 从 `LayoutMap::resolve` 的 `bottom_pad`
/// 判据里去掉（或让 `functions.rs` 不登记它）⇒ 本用例在 -O2 下段错误。
#[test]
fn sret_hidden_pointer_survives_aggregate_return_chain() {
    let source = r#"
#include <stdlib.h>
#include <string.h>

struct marker {
    struct marker *next;
    unsigned int offset;
};

struct data {
    unsigned int len;
    char *val;
    struct marker *markers;
};

static void *xrealloc(void *p, unsigned int n)
{
    void *np = realloc(p, n);
    if (!np)
        abort();
    return np;
}

static struct data data_grow_for(struct data d, unsigned int xlen)
{
    struct data nd;
    unsigned int newsize;

    if (xlen == 0)
        return d;

    nd = d;
    newsize = xlen;
    while ((d.len + xlen) > newsize)
        newsize *= 2;
    nd.val = xrealloc(d.val, newsize);
    return nd;
}

static struct data data_append_markers(struct data d, struct marker *m)
{
    struct marker **mp = &d.markers;

    while (*mp)
        mp = &((*mp)->next);
    *mp = m;
    return d;
}

static struct data data_add_marker(struct data d, unsigned int type)
{
    struct marker *m = malloc(sizeof(*m));
    if (!m)
        abort();
    m->next = 0;
    m->offset = d.len;
    (void)type;
    return data_append_markers(d, m);
}

static struct data data_copy_escape_string(const char *s, int len)
{
    int i = 0;
    struct data d;
    char *q;

    d = data_add_marker((struct data){0}, 1);
    d = data_grow_for(d, len + 1);

    q = d.val;
    while (i < len) {
        char c = s[i++];
        q[d.len++] = c;
    }
    q[d.len++] = '\0';
    return d;
}

int main(void)
{
    struct data d = data_copy_escape_string("hello", 5);

    if (d.len != 6)
        return 1;
    if (!d.val || strcmp(d.val, "hello") != 0)
        return 2;
    if (!d.markers || d.markers->offset != 0)
        return 3;
    free(d.val);
    free(d.markers);
    return 0;
}
"#;
    for opt in ["-O0", "-O1", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("sret-agg-return-chain", source, &[opt]);
        assert!(
            out.status.success(),
            "{opt}: compile failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(
            rc, 0,
            "{opt}: aggregate sret return chain corrupted the hidden pointer (fails={rc})"
        );
    }
}

/// 成员左值上的**聚合链式赋值**必须把内层的**值**传给外层目标。
///
/// `a = b = c` 的值是「赋完之后 a 那个对象」，聚合类型按地址交付；内层赋值必须先
/// 把 c 搬到 b，外层再照着 b 的**内容**搬。修复前成员左值走的是「无条件 rep movsb」
/// 通道（比 `Ident` 左值的 `assign_needs_whole_copy` 宽），内层把 rax 留成**源地址**，
/// 外层的 General RHS 分支又把这个地址当数据存进暂存槽 —— 4 B 的聚合于是把源地址
/// 低 4 字节写进目标。
///
/// 现场（Linux 7.1 allmodconfig，`security/commoncap.c:963` 与 `kernel/cred.c:248`）：
/// `new->suid = new->fsuid = new->euid;` 让 `struct cred` 的 saved-uid/saved-gid 变成
/// 内核堆指针的低 32 位（`/proc/self/status` 的 `Uid: 0 0 <指针> 0`），
/// `pidfd_open_test` 报 "suid 0 does not match suid from ioctl …"。
#[test]
fn aggregate_chained_assign_member_delivers_value() {
    let source = r#"
typedef struct { unsigned int val; } kuid_t;
typedef struct { unsigned int val; } kgid_t;

struct cred {
    int dummy;
    kuid_t uid;
    kgid_t gid;
    kuid_t suid;
    kgid_t sgid;
    kuid_t euid;
    kgid_t egid;
    kuid_t fsuid;
    kgid_t fsgid;
};

struct big { long a, b; };
struct box { struct big x, y, z; };

static void prep(struct cred *n)
{
    n->suid = n->fsuid = n->euid;
    n->sgid = n->fsgid = n->egid;
}

static void chain_big(struct box *p, struct box *q)
{
    p->x = p->y = q->z;
}

int main(void)
{
    struct cred c;
    c.euid.val = 7;
    c.egid.val = 9;
    c.suid.val = 111;
    c.sgid.val = 222;
    c.fsuid.val = 333;
    c.fsgid.val = 444;
    prep(&c);
    if (c.fsuid.val != 7) return 1;
    if (c.suid.val != 7) return 2;      /* 修复前是 &c.euid 的低 32 位 */
    if (c.fsgid.val != 9) return 3;
    if (c.sgid.val != 9) return 4;      /* 修复前是 &c.egid 的低 32 位 */

    struct box p = { { 0, 0 }, { 0, 0 }, { 0, 0 } }, q;
    q.z.a = 11;
    q.z.b = 22;
    chain_big(&p, &q);
    if (p.x.a != 11 || p.x.b != 22) return 5;
    if (p.y.a != 11 || p.y.b != 22) return 6;

    /* 语句表达式（小聚合，rax 交付的是缓冲地址）作为成员赋值的右侧 */
    struct big src = { 33, 44 };
    struct box b = { { 0, 0 }, { 0, 0 }, { 0, 0 } };
    b.z = ({ struct big t = src; t; });
    if (b.z.a != 33 || b.z.b != 44) return 7;
    return 0;
}
"#;
    for opt in ["-O0", "-O1", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("agg-chain-member", source, &[opt]);
        assert!(
            out.status.success(),
            "{opt}: compile failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rc = run_exe(&exe);
        let _ = fs::remove_file(&exe);
        assert_eq!(
            rc, 0,
            "{opt}: aggregate chained assignment through a member stored a pointer, not the value (fails={rc})"
        );
    }
}

/// 普通 libm 名的常量折叠与 pow 恒等化简（implicit_builtins pass）：
/// 夹具不链 libm，sqrt/exp/log/sin/cos/tan/atan 的常量实参和
/// pow(x,±0)/pow(1,y) 必须全部折成字面量，否则运行期调用让链接失败
/// （gcc.dg/torture/builtin-math-1.c 的 dg-do link 判据）。
#[test]
#[cfg(unix)]
fn implicit_math_builtins() {
    let src = include_str!("../fixtures/c/implicit_math_builtins.c");
    let (out, exe) = run_compile_and_run("implicit-math-builtins", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "普通 libm 名未折叠或有 link_error 残留");
    let _ = fs::remove_file(&exe);
}

/// __builtin_sin 的常量折叠与 MPFR 正确舍入位级一致（hi_float DD 内核）：
/// 三个 hex float 输入的证据值来自 gcc.dg/torture/builtin-sin-mpfr-1.c，
/// libm crate 的 sin 在其中两个上差 1 ulp。夹具不链 libm：漏折即链接失败。
#[test]
#[cfg(unix)]
fn sin_mpfr_rounding() {
    let src = include_str!("../fixtures/c/sin_mpfr_rounding.c");
    let (out, exe) = run_compile_and_run("sin-mpfr-rounding", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "__builtin_sin 折叠值与 MPFR 正确舍入不一致或有 link_error 残留");
    let _ = fs::remove_file(&exe);
}

/// ldexp/scalbn/scalbln 恒等化简 + long double 精确缩放：
/// 特值底数（±0/±Inf/NaN）、f(x,0)=x 退化、LDBL_MIN/MAX × exp2l
/// 的 80 位精确对拍、负 NaN 符号保留。夹具不链 libm：漏折即链接失败。
#[test]
#[cfg(unix)]
fn ldexp_identity_scaling() {
    let src = include_str!("../fixtures/c/ldexp_identity_scaling.c");
    let (out, exe) = run_compile_and_run("ldexp-identity-scaling", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "ldexp 恒等/缩放未折叠或有 link_error 残留");
    let _ = fs::remove_file(&exe);
}

/// C11 6.7.6.3p15：数组形参退化成指针后，只有写在方括号里的 qualifier 才落到
/// 那枚指针上。`const char *const patterns[]` 的 `const` 属于**元素指针**，
/// 退化后的形参自己不带 `const`，所以 `patterns++` 必须合法（`match()` 在
/// `scripts/mod/modpost.c` 里就是这个形状）。旧口径误把 `*const` 记成形参自己的
/// 顶层 qualifier，于是 dcc 报 `E1194: increment of read-only parameter`，构建树里
/// 凡是重编 host tool 的步骤都会断在 modpost。
#[test]
fn array_parameter_decay_keeps_pointer_writable() {
    let src = r#"
static int match(const char *s, const char *const patterns[])
{
    const char *p;
    while ((p = *patterns++) != 0) { if (p == s) return 1; }
    return 0;
}
int f(const char *s)
{
    static const char *const a[] = {"x", 0};
    return match(s, a);
}
"#;
    for opt in ["-O0", "-O2"] {
        let (out, obj) = run_object_test_flags("array-param-decay", src, &[opt]);
        assert!(
            out.status.success(),
            "{opt}: 数组形参的 `*const` 被误记成形参自己的 const: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let _ = std::fs::remove_file(&obj);
    }
}

/// `_BitInt(N)`（N < 64）的**位精确回绕**：值域是 N 位，不是承载整型的 8/16/32 位。
/// 覆盖初始化、赋值、复合赋值、函数实参/返回四条转换边界。
/// 期望退出码按手算：(-2) + 10*0 + 100*(-56) + 1000*(-16) = -21602 ⇒ 低字节 158。
#[test]
fn bitint_narrow_wraparound_is_bit_precise() {
    let src = "_BitInt(3) add3(_BitInt(3) a, _BitInt(3) b) { return a + b; }\n\
               unsigned _BitInt(4) inc(unsigned _BitInt(4) u) { u += 1; return u; }\n\
               int main(void) {\n\
                   _BitInt(3) a = 3;\n\
                   _BitInt(3) r = add3(a, a);\n\
                   unsigned _BitInt(4) w = 15;\n\
                   unsigned _BitInt(4) w2 = inc(w);\n\
                   _BitInt(8) m = 100;\n\
                   _BitInt(8) m2 = m + m;\n\
                   _BitInt(5) s = 2;\n\
                   s <<= 3;\n\
                   int sum = 0;\n\
                   sum += (int)r;\n\
                   sum += 10 * (int)w2;\n\
                   sum += 100 * (int)m2;\n\
                   sum += 1000 * (int)s;\n\
                   return sum;\n\
               }\n";
    let (out, exe) = run_compile_and_run_flags("bitint-wraparound", src, &["-std=c2y"]);
    assert!(
        out.status.success(),
        "-std=c2y 编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(run_exe(&exe), 158, "_BitInt(N) 回绕语义不对");
}

/// 整数返回的数学内建（`lround`/`llrint`/`lceil`/`llfloor`）在**非恒参**调用点
/// 也必须有真实现（此前只有 `const_eval` 的常量折叠路径，非恒参直接 E0018）。
/// 期望值与宿主 gcc -O2 -lm 的输出逐字一致：`3 2 -2 -3` / `4 4`。
#[test]
fn int_returning_math_builtins_have_runtime_path() {
    let src = "#include <stdio.h>\n\
               volatile double v = 2.5;\n\
               volatile double w = -2.3;\n\
               int main(void) {\n\
                   printf(\"%ld %lld %ld %lld\\n\",\n\
                       __builtin_lround(v), __builtin_llrint(v),\n\
                       __builtin_lceil(w), __builtin_llfloor(w));\n\
                   printf(\"%ld %lld\\n\", __builtin_lroundf(3.5f), __builtin_llrintl(4.5L));\n\
                   return 0;\n\
               }\n";
    let (out, exe) = run_compile_and_run_flags("int-math-runtime", src, &["-lm"]);
    assert!(out.status.success(), "编译失败: {}", String::from_utf8_lossy(&out.stderr));
    let (code, stdout, _) = run_exe_bounded(&exe);
    assert_eq!(code, 0, "运行退出码不对");
    assert_eq!(String::from_utf8_lossy(&stdout), "3 2 -2 -3\n4 4\n", "运行期取整语义不对");
}
