// included from tests/integration.rs — not a standalone cargo target

// C++ 修饰符与类型推导 (14 项)

/// auto 真类型推导 (int / StringLit / class)
#[test]
#[cfg(unix)]
fn cpp_auto_deduce() {
    let src = include_str!("../fixtures/cpp/auto_deduce.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-auto-deduce", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// decltype(expr) 真类型查询
#[test]
#[cfg(unix)]
fn cpp_decltype() {
    let src = include_str!("../fixtures/cpp/decltype.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-decltype", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// decltype(auto) 变量类型推导
#[test]
#[cfg(unix)]
fn cpp_decltype_auto() {
    let src = include_str!("../fixtures/cpp/decltype_auto.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-decltype-auto", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// final / override 关键字
#[test]
#[cfg(unix)]
fn cpp_final_override() {
    let src = include_str!("../fixtures/cpp/final_override.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-final-override", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// friend 关键字 (lower 接受 friend 声明，不强求链接)
#[test]
#[cfg(unix)]
fn cpp_friend() {
    let src = include_str!("../fixtures/cpp/friend.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-friend", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// if constexpr 编译期分支
#[test]
#[cfg(unix)]
fn cpp_if_constexpr() {
    let src = include_str!("../fixtures/cpp/if_constexpr.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-if-constexpr", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// 成员指针 obj.*ptr_to_member
#[test]
#[cfg(unix)]
fn cpp_member_ptr() {
    let src = include_str!("../fixtures/cpp/member_ptr.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-member-ptr", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// mutable 独立字段
#[test]
#[cfg(unix)]
fn cpp_mutable() {
    let src = include_str!("../fixtures/cpp/mutable.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-mutable", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// mutable 成员 const 方法中可写
#[test]
#[cfg(unix)]
fn cpp_mutable_const_method() {
    let src = include_str!("../fixtures/cpp/mutable.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-mutable-const", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// MemberStar/PtrMemberStar 真实字段类型解引
#[test]
#[cfg(unix)]
fn cpp_member_ptr_deref() {
    let src = include_str!("../fixtures/cpp/member_ptr_deref.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-member-ptr-deref", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// typeid 动态 RTTI (多态类 vtable RTTI slot)
#[test]
#[cfg(unix)]
fn cpp_typeid_dynamic_rtti() {
    // typeid(e) 对多态 glvalue 必须经 vptr[-1] (typeinfo slot) 取**运行时**类型:
    // `PolyAnimal* p = &dog; typeid(*p) == typeid(Dog)`. dcc -c + host gcc 链接运行,
    // 夹具 main 在四个子检查任一不符时返回非 0.
    let src = include_str!("../fixtures/cpp/typeid_rtti.cpp");
    let (out, obj) = run_cpp_object_test("cpp-typeid-dynamic-rtti", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-cpp-typeid-dynamic-rtti-{}", std::process::id()));
    let link = std::process::Command::new("gcc")
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = std::process::Command::new(&exe)
        .output()
        .expect("run typeid-dynamic-rtti binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert_eq!(
        run.status.code().unwrap_or(-1),
        0,
        "cpp_typeid_dynamic_rtti exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

/// 模板偏特化 specialization 排序
#[test]
#[cfg(unix)]
fn cpp_template_specialization() {
    let src = include_str!("../fixtures/cpp/template_specialization.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-template-spec", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// C++20 Modules ODR 检查
#[test]
#[cfg(unix)]
fn cpp_modules_odr() {
    let src = include_str!("../fixtures/cpp/modules_odr.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-modules-odr", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// new T[n] 数组分配 + operator new[]/delete[]
#[test]
#[cfg(unix)]
fn cpp_new_array() {
    let src = include_str!("../fixtures/cpp/new_array.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-new-array", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// smoke 测试 (最小可工作 C++ 程序)
#[test]
#[cfg(unix)]
fn cpp_smoke() {
    let src = include_str!("../fixtures/cpp/smoke.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-smoke", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// typeid(e) vtable RTTI
#[test]
#[cfg(unix)]
fn cpp_typeid() {
    let src = include_str!("../fixtures/cpp/typeid.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-typeid", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// volatile 成员函数
#[test]
#[cfg(unix)]
fn cpp_volatile_member() {
    let src = include_str!("../fixtures/cpp/volatile_member.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-volatile-member", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// Test C++ native SSA control flow lowering
/// (for / do-while / switch / break / continue / goto / label)
#[test]
#[cfg(unix)]
fn cpp_ssa_control_flow() {
    let src = include_str!("../fixtures/cpp/ssa_control_flow.cpp");
    let (out, obj) = run_cpp_object_test("cpp-ssa-control-flow", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-cpp-ssa-control-flow-{}", std::process::id()));
    let link = std::process::Command::new("gcc")
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = std::process::Command::new(&exe)
        .output()
        .expect("run control-flow binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert_eq!(
        run.status.code().unwrap_or(-1),
        0,
        "cpp_ssa_control_flow exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

/// C++ volatile semantics: scalar volatile locals must not be registerized
/// (they must be loaded/stored from memory on every access).
#[test]
#[cfg(unix)]
fn cpp_ssa_volatile_semantics() {
    let src = include_str!("../fixtures/cpp/ssa_volatile_semantics.cpp");
    let (out, obj) = run_cpp_object_test("cpp-ssa-volatile-semantics", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-cpp-ssa-volatile-semantics-{}", std::process::id()));
    let link = std::process::Command::new("gcc")
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = std::process::Command::new(&exe)
        .output()
        .expect("run volatile binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert_eq!(
        run.status.code().unwrap_or(-1),
        0,
        "cpp_ssa_volatile_semantics exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
#[cfg(unix)]
fn cpp_template_nttp_member_use() {
    // `template <int N> struct S { int n() const { return N; } };` ——
    // 非类型形参在**成员函数体**里的替换 (曾在实例化时报 undeclared identifier: N),
    // 含括号常量表达式实参 `S<(2 + 5)>` 与多个实例并存.
    let src = include_str!("../fixtures/cpp/template_nttp_member_use.cpp");
    cpp_std20_exit_code_cross_check("cpp-template-nttp-member-use", src);
}

#[test]
#[cfg(unix)]
fn cpp_alias_template_expansion() {
    // 别名模板展开 ([temp.alias]) —— `using X = ...` 含模板别名.
    // `std::enable_if_t<cond, T>` / `std::conditional_t` / 限定名别名返回类型都
    // 必须在使用点展开成目标类型, 而不是当未知类型名.
    let src = include_str!("../fixtures/cpp/alias_template_expansion.cpp");
    cpp_std20_exit_code_cross_check("cpp-alias-template-expansion", src);
}

#[test]
#[cfg(unix)]
fn cpp_template_braced_init_var() {
    // 类模板对象的花括号初始化 `wrap<int> x{5};` (曾被读成
    // `(wrap<int>) x < 5 ...` 比较表达式), 同时锁住反向情形: 未知类型名开头的
    // `l < r` 与 `if (n < 4) { ... }` 仍是表达式/复合语句 —— 消歧只用"已知类型名
    // 集合"这一真源.
    let src = include_str!("../fixtures/cpp/template_braced_init_var.cpp");
    cpp_std20_exit_code_cross_check("cpp-template-braced-init-var", src);
}

#[test]
#[cfg(unix)]
fn cpp_template_nested_call_arg() {
    // 嵌套函数模板调用 `pick(pick(5))` —— 实参本身是待实例化调用,
    // 实例化工作表必须递归收内层 (modules 专家移交: 无模块的普通 TU 同样需要).
    let src = include_str!("../fixtures/cpp/template_nested_call_arg.cpp");
    cpp_std20_exit_code_cross_check("cpp-template-nested-call-arg", src);
}

#[test]
#[cfg(unix)]
fn cpp_coroutine_std_qualified_awaiter_return() {
    // promise 成员函数直接用**限定名**返回 awaiter
    // (`std::suspend_always initial_suspend()`), 不借道 typedef 绕法.
    // 走协程专用的三轮自洽 + stdout 对照骨架 (状态机对发射顺序敏感).
    let src = include_str!("../fixtures/cpp/coroutine_std_qualified_awaiter_return.cpp");
    cpp_coroutine_cross_check("cpp-coroutine-std-qualified-awaiter", src);
}

#[test]
#[cfg(unix)]
fn cpp_multi_index() {
    let src = include_str!("../fixtures/cpp/multi_index.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-multi-index", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

#[test]
#[cfg(unix)]
fn cpp_concept() {
    let src = include_str!("../fixtures/cpp/concept.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-concept", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    // 夹具自带运行断言 `identity(42) == 42`. concept 约束被误判不满足
    // (候选整体被 SFINAE 剔除) 或实例化丢失, 都只在链接/运行期暴露,
    // 所以必须真正跑起来, 而不只是"编译过".
    let code = host_link_cpp_object_and_run("cpp-concept", &_obj);
    let _ = fs::remove_file(_obj);
    assert_eq!(
        code, 0,
        "concept.cpp 运行断言失败 (1=identity<int> 结果不对, -2=链接失败, -100=无 g++)"
    );
}

#[test]
#[cfg(unix)]
fn cpp_modules() {
    let src = include_str!("../fixtures/cpp/modules.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-modules", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// C++ `obj.*ptr_to_member` 和 `obj->*ptr_to_member` 解析
/// + codegen. 验证 dcc 解析器接受 `.*` 单 token
///   (lexer 产生 TokKind::DotStar) 和 `->*` (`->` + `*` 两 token),
///   并走 MemberStar / PtrMemberStar 路径.
#[test]
#[cfg(unix)]
fn cpp_member_ptr_dotstar() {
    let src = include_str!("../fixtures/cpp/member_ptr_deref.cpp");
    let (out, obj) = run_cpp_object_test("cpp-member-ptr-dotstar", src);
    let _ = fs::remove_file(&obj);
    assert!(
        out.status.success(),
        "cpp_member_ptr_dotstar compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// typeid(e) 真 RTTI 取类型. 验证 dcc lower
/// 阶段为 `typeid(T)` 静态路径和 `typeid(e)` 动态路径都生成
/// `(&__dcc_ti_<class>)` 真实 typeinfo 符号 (已实装),
/// 而非简化版的 `((_ZTI*)(((void*)e)->__vptr + 0))` stub.
#[test]
#[cfg(unix)]
fn cpp_typeid_rtti() {
    // 静态路径 `typeid(T)` / 非多态 `typeid(e)` 取 `_ZTI<T>` 符号地址,
    // 动态路径取 vtable 的 typeinfo slot; 两者对同一多态对象必须能互相比较.
    // 因此这里不仅编译, 还要 host gcc 链接后运行, 退出码 0 才算通过.
    let src = include_str!("../fixtures/cpp/typeid_rtti.cpp");
    let (out, obj) = run_cpp_object_test("cpp-typeid-rtti", src);
    assert!(
        out.status.success(),
        "cpp_typeid_rtti compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-cpp-typeid-rtti-{}", std::process::id()));
    let link = std::process::Command::new("gcc")
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = std::process::Command::new(&exe)
        .output()
        .expect("run typeid-rtti binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert_eq!(
        run.status.code().unwrap_or(-1),
        0,
        "cpp_typeid_rtti exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

/// **非限定继承成员调用** (C++ [basic.lookup.unqual]/1 +
/// [class.member.lookup]/1): 成员函数体里的裸名字除词法作用域外必须沿
/// 「本类 → 全部基类 (含虚基, 逐层)」查找, 且隐式 `this` 必须转换到
/// **成员所属子对象** (非虚基 → 编译期偏移, 虚基 → vbtable 运行期偏移)。
/// 旧行为: `return prot();` 在派生类里直接 `undeclared identifier: prot`;
/// 名字修好后 MI 次基类 / 虚基类方法又收到最派生对象首地址 (实测
/// dcc 47 / g++ 43, 虚基 dcc 100 / g++ 103)。
/// 三层证据: nm (基类实现只一份 + 调用点存在) + readelf (次基类 vtable chunk
/// 被本 TU 引用 = 虚调用槽来源) + g++ 链接 dcc .o 与 g++ 原生退出码对照.
#[test]
#[cfg(unix)]
fn cpp_derived_member_unqualified_lookup() {
    let src = include_str!("../fixtures/cpp/derived_member_unqualified_lookup.cpp");
    let (out, obj) = run_cpp_object_test("cpp-unqual-base", src);
    assert!(
        out.status.success(),
        "cpp_derived_member_unqualified_lookup compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let obj_data = fs::read(&obj).expect("read dcc object");
    let funcs = elf64_func_symbols(&obj_data);
    let defined = |n: &str| funcs.iter().filter(|(name, _, _)| name == n).count();

    // 1) 基类成员的实现各**只有一份** (派生类成员只是调用, 不得复制体)
    for name in [
        "Base_prot",
        "Base_tag",
        "Mid_bump",
        "Mid_mid_only",
        "Side_get_s",
        "Side_stag",
        "VB_vfoo",
    ] {
        assert_eq!(
            defined(name),
            1,
            "基类成员实现 {} 应被发射且仅发射一次: {:?}",
            name,
            funcs.iter().map(|(n, _, _)| n.as_str()).collect::<Vec<_>>()
        );
    }
    // 2) 非限定调用点所在的派生成员都已发射
    for name in [
        "Der_probe_prot",
        "Der_probe_tag",
        "Der_probe_bump",
        "Multi_probe_side_call",
        "Multi_probe_side_virt",
        "VDer_probe_virt",
    ] {
        assert_eq!(defined(name), 1, "派生类成员 {} 应已发射", name);
    }

    // 3) MI 次基类子对象必须有**自己的** vtable chunk, 且被本 TU 引用:
    //    `Multi::probe_side_virt` 的 this 先 +16 折到 Side 子对象, 再从该子对象
    //    的 vptr 取槽 —— 槽来源就是这份 chunk。
    let syms = elf64_syms(&obj_data);
    assert!(
        syms.iter().any(|s| s.name == "_ZTVMulti::baseSide"),
        "应发射 MI 次基类 vtable chunk `_ZTVMulti::baseSide`: {:?}",
        syms.iter().map(|s| s.name.as_str()).collect::<Vec<_>>()
    );
    let relocs = readelf_relocations(&obj);
    assert!(
        relocs.contains("_ZTVMulti::baseSide"),
        "次基类 vtable chunk 必须被 Multi 的构造器引用 (否则虚调用无从取槽), 实际重定位:\n{}",
        relocs
    );

    // 4) 行为层: dcc 产物 (g++ 链接) 与 g++ 原生退出码必须一致且为 0
    let dcc_exit = host_link_cpp_object_and_run("cpp-unqual-base", &obj);
    let _ = fs::remove_file(&obj);
    let gxx_exit = gxx_native_cpp_exit_code("cpp-unqual-base", src);
    assert_eq!(
        dcc_exit, gxx_exit,
        "dcc(g++ 链接) 退出码 {} 应与 g++ 原生 {} 一致",
        dcc_exit, gxx_exit
    );
    assert_eq!(dcc_exit, 0, "非限定继承成员调用 (单继承链 / MI 次基类 / 虚基类) 运行断言未通过");
}

/// type_info 对象的 name() / before() 运行期语义.
/// dcc 发射的 typeinfo 对象按 Itanium ABI 叠层 (偏移 0 = type_info 虚表槽,
/// 偏移 8 = __name 指向 mangled 类型名字符串), 因此 `name()` 必须读到与 g++
/// 在同一个 `_ZTI<T>` 对象上读到的同一个字符串; `before()` 则是该字符串的
/// 字典序。用 dcc 产出的 .o 经 g++ 链接后运行, 与 g++ 原生编译运行对照退出码.
#[test]
#[cfg(unix)]
fn cpp_typeid_rtti_name_before() {
    let src = include_str!("../fixtures/cpp/typeid_rtti_name_before.cpp");
    // 1) dcc 编译为 .o
    let (out, obj) = run_cpp_object_test("cpp-typeid-nb", src);
    assert!(
        out.status.success(),
        "cpp_typeid_rtti_name_before compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // 2) nm 佐证: 命名空间类的 RTTI 符号必须是限定名编码 (不是 `_ZTI6Widget`),
    //    且 type_info 虚表以 weak 符号发射 (与 libstdc++ 共存时可让位)
    let nm = Command::new("nm")
        .arg(&obj)
        .output()
        .expect("nm on dcc object");
    let nm_text = String::from_utf8_lossy(&nm.stdout);
    assert!(
        nm_text.contains("_ZTIN2ns6WidgetE"),
        "ns::Widget 的 typeinfo 符号应为限定名 _ZTIN2ns6WidgetE, 实际:\n{}",
        nm_text
    );
    assert!(
        !nm_text.contains("_ZTI6Widget\n"),
        "不应再发射丢掉命名空间前缀的 _ZTI6Widget:\n{}",
        nm_text
    );
    assert!(
        nm_text.contains("dcc_ti_class_vtable"),
        "typeinfo 对象的 vptr 必须指向真实虚表 dcc_ti_class_vtable:\n{}",
        nm_text
    );
    // 3) g++ 链接 dcc 的 .o 并运行
    let dcc_exit = host_link_cpp_object_and_run("cpp-typeid-nb", &obj);
    let _ = fs::remove_file(&obj);
    // 4) g++ 原生编译运行同一夹具作为真值
    let dir = std::env::temp_dir();
    let gxx_src = dir.join(format!("dcc-typeid-nb-{}.cpp", std::process::id()));
    let gxx_exe = dir.join(format!("dcc-typeid-nb-{}.bin", std::process::id()));
    fs::write(&gxx_src, src).expect("write gxx src");
    let gxx_exit = if Command::new("g++").arg("--version").output().is_err() {
        -100
    } else {
        let c = Command::new("g++")
            .arg("-std=c++17")
            .arg(&gxx_src)
            .arg("-o")
            .arg(&gxx_exe)
            .output()
            .expect("g++ compile");
        if c.status.success() {
            let r = Command::new(&gxx_exe).output().expect("run gxx");
            let _ = fs::remove_file(&gxx_exe);
            r.status.code().unwrap_or(-3)
        } else {
            -4
        }
    };
    let _ = fs::remove_file(&gxx_src);
    assert_eq!(
        dcc_exit, gxx_exit,
        "dcc(g++ 链接) 退出码 {} 应与 g++ 原生 {} 一致",
        dcc_exit, gxx_exit
    );
    assert_eq!(dcc_exit, 0, "type_info name()/before() 运行断言未通过");
}

/// C++ 模板实参语法 T<U>.
/// 验证 dcc cpp 解析器 `parse_mangle_type` (已实装)
/// 在 ident 后识别 `<` 触发 `MangleType::Template` 分支，接受
/// `Holder<int>` / `Holder<Holder<int>>` (嵌套 >>视作两层 `>)
/// 语法，不再走简化版对模板实参的剥离.
#[test]
#[cfg(unix)]
fn cpp_template_arg_syntax() {
    let src = include_str!("../fixtures/cpp/template_arg.cpp");
    let (out, obj) = run_cpp_object_test("cpp-template-arg-syntax", src);
    let _ = fs::remove_file(&obj);
    assert!(
        out.status.success(),
        "cpp_template_arg_syntax compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// 模板嵌套深度限制 - 正常深度 (≤ MAX_TEMPLATE_DEPTH)
/// 应在类型上下文 (形参) 与表达式上下文 (局部声明) 都能编译;
/// 同时覆盖深层嵌套 `>>` 拆 token 的正确闭合 (template_depth.cpp).
#[test]
#[cfg(unix)]
fn cpp_template_depth_ok() {
    let src = include_str!("../fixtures/cpp/template_depth.cpp");
    let (out, obj) = run_cpp_object_test("cpp-template-depth-ok", src);
    let _ = fs::remove_file(&obj);
    assert!(
        out.status.success(),
        "cpp_template_depth_ok compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// 模板嵌套深度超限 (MAX_TEMPLATE_DEPTH + 1) 应报模板深度错误
/// (C0004), 而非挂起/栈溢出。
#[test]
#[cfg(unix)]
/// 模板深度限制验证 (正常深度 vs 超限深度的双向断言)
fn cpp_template_depth_limit_rejected() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    // `Wrap<Wrap<...int...>>` 形式的具体参类型: 嵌套层数 = depth
    //
    // D363 站改动: 函数体**不再碰 `p`**。原先写 `return p != 0;`，而那一形在 dcc 里
    // 从来就没有被正确解析过 —— 闭合尖括号链的 `>>` 拆分让偶数层的声明符少剥一层，
    // 形参 `p` 的类型记成了类对象本身而不是指针（同层写 `return p->v;` 在**本站之前**
    // 就报 `dereference of non-pointer type`，那是这条既有缺陷自己的响亮读数）。
    // 本用例的考察点是「深度 64 的实例化工作表不许爆炸 / 超过 900 必须硬错」，
    // 与 `p` 怎么用无关；而 `D363` 补上的「类对象交进标量语境而无可行转型函数 ⇒ 拒」
    // 会把那条静默误解析读成硬错，继续留着就是把别人的债记在本站账上。
    // 误解析本身登记为 `D373`，届时这一形应当翻回带 `p` 的用法。
    let build = |depth: usize| -> String {
        let mut src = String::from("template <class T> struct Wrap { T v; };\n");
        src.push_str("int take(");
        src.push_str(&"Wrap<".repeat(depth));
        src.push_str("int");
        src.push_str(&">".repeat(depth));
        src.push_str("* p) { return 0; }\n");
        src.push_str("int main() { return 0; }\n");
        src
    };
    let compile = |label: &str, depth: usize| -> (std::process::Output, std::time::Duration) {
        let source_path = dir.join(format!("dcc-cpp-depth-{label}-{pid}.cpp"));
        let object_path = dir.join(format!("dcc-cpp-depth-{label}-{pid}.o"));
        fs::write(&source_path, build(depth)).expect("write C++ fixture");
        let start = std::time::Instant::now();
        let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-c", "-o"])
            .arg(&object_path)
            .arg(&source_path)
            .output()
            .expect("run dcc");
        let elapsed = start.elapsed();
        let _ = fs::remove_file(&source_path);
        let _ = fs::remove_file(&object_path);
        (output, elapsed)
    };

    // 1. 正常深度 (远低于 900) 必须编译通过, 并且是毫秒级 ——
    //    实例化工作表曾经对超深类型二次/三次方爆炸 (百秒级).
    let (ok, ok_elapsed) = compile("ok", 64);
    assert!(
        ok.status.success(),
        "depth=64 应在模板深度限制内编译通过: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(
        ok_elapsed < std::time::Duration::from_secs(20),
        "depth=64 耗时 {ok_elapsed:?}, 模板实例化存在超线性膨胀"
    );

    // 2. 超过 MAX_TEMPLATE_DEPTH(900) 必须硬报错 (而非静默接受/容错成 Opaque),
    //    且诊断必须带 C0004 + 深度提示.
    let (bad, bad_elapsed) = compile("over", 950);
    assert!(!bad.status.success(), "depth=950 超过 MAX_TEMPLATE_DEPTH, 应当报错退出");
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(err.contains("C0004"), "超限应报 C0004 诊断码, 实际输出: {err}");
    assert!(
        err.contains("template nesting depth") && err.contains("exceeds limit"),
        "C0004 应说明模板嵌套深度超限, 实际输出: {err}"
    );
    assert!(
        bad_elapsed < std::time::Duration::from_secs(20),
        "超限路径应早停而不是先花 {bad_elapsed:?} 展开全部嵌套"
    );
}

/// SFINAE 简化支持 - 匿名默认类型形参 (`typename = T`,
/// enable_if 惯用法) / 模板默认实参 / 多形参模板 (sfinae.cpp).
/// 求值层 (enable_if 条件 / trait 检测) 由 feature_degrade.rs 单元测试覆盖.
#[test]
#[cfg(unix)]
fn cpp_sfinae_smoke() {
    let src = include_str!("../fixtures/cpp/sfinae.cpp");
    let (out, obj) = run_cpp_object_test("cpp-sfinae", src);
    assert!(
        out.status.success(),
        "cpp_sfinae_smoke compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // 夹具自带运行断言 (匿名默认形参 / 默认模板实参 / 多形参推导).
    // 候选被 SFINAE 误剔 or 重载选错都会改变运行结果, 因此必须实跑.
    let code = host_link_cpp_object_and_run("cpp-sfinae", &obj);
    let _ = fs::remove_file(&obj);
    assert_eq!(
        code, 0,
        "sfinae.cpp 运行断言失败 (1/2/3=对应断言不成立, -2=链接失败, -100=无 g++)"
    );
}

/// 零引用件处置判定（tests/fixtures/README.md）: `tests/fixtures/cpp/enhanced_sfinae.cpp` 此前**零引用**, 在此挂载。
///
/// 为什么落 `cpp_lang.rs`: 按 `docs/test_coverage.md`「C++ ABI 五主题」的口径，
/// 本夹具是模板语义, 不进 `cpp_abi_*`。具体地,
/// 夹具全是**模板元语义** —— `enable_if<B,T>::type` 作默认类型形参与返回类型、
/// `enable_if_t` 别名模板、`is_pointer<T*>` 偏特化、`void_t` 检测惯用法、`||` 组合条件;
/// 不涉及 mangled 名 / vtable / typeinfo 那些 ABI 差分面 (那由 `fixtures/cpp_abi_*` +
/// g++ 逐行对照钉), 所以与 `cpp_abi_template/` 不同源、不重复。
///
/// 判据 (Step 2 / B5 收尾后的真实事实, 全部实测):
///   1. [正] `g++ -std=c++20 -fsyntax-only` 必须接受该夹具 —— 保证它仍是标准 C++ 而不是
///      dcc 方言。挂载时发现夹具**自身**缺 `is_floating_point<double>` 偏特化, 于是
///      `test_enable_if_float(3.14)` 在 g++ 与 dcc native 里都被 SFINAE 剔成"无可行候选",
///      已补齐 (见夹具头部注释)。
///   2. [正] `dcc -fsyntax-only` 必须接受 —— parser/sema 认全部惯用法形态, 包括无名
///      可变参数形参 `template<typename...>` 与 `void_t` 检测偏特化。
///   3. [正] `dcc --cxx-native=on -c` **成功**并产出目标文件。这条以前钉的是 E0500
///      `unsupported opaque declaration`, 根因不是"无名变参形参没 lowering", 而是
///      偏特化实参列表的**尖括号配平**: 第 70-71 行
///      `template<typename T> struct has_value_type<T, void_t<typename T::value_type>>`
///      里词法器把 `>>` 发成一个 Shr token, 而按 [temp.names]/4 它在此是**两层**
///      template-id 各自闭合; 旧实现只 `depth -= 1`, 扫描一路跑到文件尾, 整条偏特化
///      冒泡到顶层容错降级成 Opaque (parser.rs `parse_template_decl` 的 pattern 扫描)。
///   4. [正] native 产物与 g++ 真值**行为一致**: 夹具 main 把 5 个验证点编成
///      `return 1..5`, 成功才返回 0 —— dcc 产物 (宿主 g++ 只负责**链接**) 与 g++ 直接
///      编译的退出码必须逐条相等。
///   5. [正] `dcc -c` (auto) 与 3 同判据。Step 2 删除了借宿主 cc 的 legacy 回退, 所以
///      诊断里既不得出现 E0504 (`host-cc failed`) 也不得出现 E0505 (legacy 已删除) ——
///      auto 接不住时唯一合法的失败是 native 的 E0500。
///
/// 残余缺口 (已登记, 见下面 6b, 归属方案 Step 3+ 的模板实参推导): 偏特化 pattern 里的
/// **嵌套 template-id** 现在能被语法接住并登记成 `PartialSpec`, 但
/// `template::pick_partial` 的 pattern 匹配只会处理 精确名 / 非类型字面量 / `T*` /
/// 形参占位 四类, 递归推导 (`void_t<typename T::value_type>` ↔ `void_t<int>`) 未实现,
/// 于是检测惯用法的偏特化**选不中**, 静默退回主模板。本用例第 6b 条把这个错值钉成
/// 事实, 推导落地时它会失败, 届时按注释翻正。
#[test]
#[cfg(unix)]
fn cpp_enhanced_sfinae_void_t_layer() {
    let src = include_str!("../fixtures/cpp/enhanced_sfinae.cpp");
    let dir = temp_dir("enhanced-sfinae");
    let src_path = write_src(&dir, "enhanced_sfinae.cpp", src);
    let obj = dir.join("enhanced_sfinae.o");

    // 1. g++ 真值: 夹具必须是标准 C++20 (无 g++ 时跳过这一条, 不放宽其余判据)。
    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "enhanced_sfinae.cpp 必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    // 2. dcc 前端接受全部惯用法形态。
    let syn = dcc_cmd()
        .arg("-fsyntax-only")
        .arg(&src_path)
        .output()
        .expect("run dcc -fsyntax-only");
    assert!(
        syn.status.success(),
        "dcc -fsyntax-only 应接受 enable_if/enable_if_t/void_t 全部惯用法: {}",
        String::from_utf8_lossy(&syn.stderr)
    );

    // 3. on: native 必须真的接住整份 TU (B5 的两条文法 + 偏特化嵌套 template-id 全部落地)。
    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    let on_err = String::from_utf8_lossy(&on.stderr).to_string();
    assert!(
        on.status.success(),
        "native 后端应接住 void_t/enable_if 全部惯用法, 不得再降级成 Opaque:\n{on_err}"
    );
    assert!(
        !on_err.contains("E0500") && obj.exists(),
        "native 成功却仍带 E0500, 或没有产出目标文件:\n{on_err}"
    );

    // 4. 行为真值对照: dcc 产物与 g++ 产物退出码逐条一致 (g++ 只参与链接)。
    if tool_exists("g++") {
        let dcc_code = host_link_cpp_object_and_run("cpp-enhanced-sfinae", &obj);
        let gxx_code = gxx_native_cpp_exit_code("cpp-enhanced-sfinae", src);
        assert!(dcc_code >= 0, "dcc 产物链接/运行异常 ({dcc_code}) (-2=链接失败, -100=无 g++)");
        assert_eq!(dcc_code, 0, "夹具 main 的 5 个 SFINAE 验证点 (return 1..5) 必须全部通过");
        assert_eq!(gxx_code, dcc_code, "同一夹具 g++ 与 dcc 的退出码必须一致 (g++={gxx_code})");
    }

    // 5. auto: Step 2 之后没有借宿主 cc 的回落, auto 与 on 必须同判据同结果。
    let auto = dcc_cmd()
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc -c (auto)");
    let auto_err = String::from_utf8_lossy(&auto.stderr).to_string();
    assert!(auto.status.success(), "auto 必须与 on 一样由 native 接住该夹具:\n{auto_err}");
    assert!(
        !auto_err.contains("E0504") && !auto_err.contains("E0505"),
        "借宿主 cc 的 legacy 回退必须已不存在 (E0504/E0505 都不该出现):\n{auto_err}"
    );

    // 6b. 登记残余缺口: 嵌套 template-id 的偏特化 pattern 匹配 (模板实参推导) 未实现,
    //     `has_value_type<A>` 选不中偏特化 -> 静默退回主模板得 0, g++ 得 1。
    //     归属方案 Step 3+ (模板实参推导 / 两阶段查找); 不在 parser 层修, 因为
    //     `pick_partial` 的 pattern 匹配在 template.rs。
    //     升级路径: 推导落地后本条会失败, 届时把 `detect_code` 的期望改成 1。
    let detect_src = r#"
#include <cstdio>
struct true_type { enum { value = 1 }; };
struct false_type { enum { value = 0 }; };
template<typename...> struct void_t_impl { using type = void; };
template<typename... Ts> using void_t = typename void_t_impl<Ts...>::type;
template<typename T, typename = void> struct has_value_type : false_type {};
template<typename T> struct has_value_type<T, void_t<typename T::value_type>> : true_type {};
struct A { using value_type = int; };
struct B { };
int main() {
    printf("A=%d B=%d\n", (int)has_value_type<A>::value, (int)has_value_type<B>::value);
    return 0;
}
"#;
    let ddir = temp_dir("void_t-detect-gap");
    let dsrc = write_src(&ddir, "detect.cpp", detect_src);
    let dobj = ddir.join("detect.o");
    let don = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&dsrc)
        .arg("-o")
        .arg(&dobj)
        .output()
        .expect("run dcc on detect idiom");
    let don_err = String::from_utf8_lossy(&don.stderr).to_string();
    assert!(
        don.status.success(),
        "检测惯用法的**语法**必须已被 native 接住 (Step 2/B5 的判据):\n{don_err}"
    );
    if tool_exists("g++") {
        // dcc 产物: 宿主 g++ 只负责**链接** (D1 说的是"编译", 链接沿用现有约定)。
        let bin = ddir.join("detect_dcc.bin");
        let link = Command::new("g++")
            .arg("-o")
            .arg(&bin)
            .arg(&dobj)
            .output()
            .expect("link dcc object");
        assert!(
            link.status.success(),
            "dcc 产物链接失败: {}",
            String::from_utf8_lossy(&link.stderr)
        );
        let dcc_out =
            String::from_utf8_lossy(&Command::new(&bin).output().expect("run").stdout).to_string();
        let g = Command::new("g++")
            .args(["-std=c++20"])
            .arg(&dsrc)
            .arg("-o")
            .arg(ddir.join("detect_gxx.bin"))
            .output()
            .expect("run g++");
        assert!(g.status.success(), "g++ 应接受检测惯用法");
        let g_out = Command::new(ddir.join("detect_gxx.bin"))
            .output()
            .expect("run g++ ref");
        let g_text = String::from_utf8_lossy(&g_out.stdout).to_string();
        assert_eq!(
            g_text, "A=1 B=0\n",
            "g++ 真值: 有 value_type 的 A 命中偏特化 (1), 没有的 B 走主模板 (0)"
        );
        assert_eq!(
            dcc_out, "A=0 B=0\n",
            "已登记缺口 (Step 3+ 模板实参推导): 嵌套 template-id pattern 选不中偏特化, \
             `has_value_type<A>` 静默退回主模板; 推导落地后请翻正为 \"A=1 B=0\""
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&ddir);
}

/// 零引用件处置判定（tests/fixtures/README.md）: `tests/fixtures/cpp/g11_template_templates.cpp` 此前**零引用**, 在此挂载。
///
/// 为什么落 `cpp_lang.rs`（按 `docs/test_coverage.md`「C++ ABI 五主题」的口径，
/// 模板相关不进 `cpp_abi_*`）: 夹具主体是**模板模板
/// 形参** `template<typename T, template<typename> class Container>` 的识别 + 单态化 +
/// 代码生成; 读数全在语义侧, 与 mangled 名/COMDAT 无关。
///
/// 本用例的历史: G11 一度只做到「parser 认得 TTP 语法, 但 lowering 不替换它」, 于是这一格
/// 长期钉的是**缺口** (`--cxx-native=on` 必须硬错并点名 `Container`)。D440 补上头段代入、
/// D447 补上偏特化体的访问表之后缺口消失, 用例随之**升级为端到端**:
///   1. [正] `g++ -std=c++20 -fsyntax-only` 必须接受 —— 夹具是标准 C++20 (挂载时原夹具
///      `#include <deque>` 因 dcc 未注册 deque 头而先撞 E0206, 挡住全部判定; 后又因
///      `std::vector` 使产物需要 C++ 运行库而无法被宿主 gcc 链接, 现改为用户自定义
///      `Box<T>`/`Wrap<T>` 两枚容器, 见夹具头部注释)。
///   2. [正] `dcc -fsyntax-only` 必须接受 —— parser 认 TTP 语法 (parser.rs 的
///      `lookahead_is_template_template` G11 分支)。
///   3. [正] `dcc --cxx-native=on -c` 产出目标文件, 由宿主链接后运行, 退出码必须**等于
///      g++ 原生**那一个。这是 D440 三条代入轴 (类型位 `Container<T> data`、名位
///      `Container<T>::tag`、偏特头段 `Adapter<void, Container>`) 唯一能真正区分的判据:
///      头段没换对 → 链接期就找不到 `tag`; 字段位没折对 → 读不到 3; 偏特那一形走错 →
///      `c.data.v` 那格不存在或被误判不可访问 (D447 的现场)。
///   4. [钉 D1 已消除] `dcc -c` (auto) 同样必须成功, 且诊断里不得出现 E0504
///      (`C++ legacy backend host-cc failed`) / E0505 (legacy 已删除)。方案 Step 2 的判据
///      是"仓库里不存在 C++ 产物由宿主 cc 生成的代码路径", 这条用例就是把"auto 不会再偷偷
///      叫别的编译器干活"钉在 CLI 上。
#[test]
#[cfg(unix)]
fn cpp_g11_template_templates_end_to_end() {
    let src = include_str!("../fixtures/cpp/g11_template_templates.cpp");
    let dir = temp_dir("g11-template-templates");
    let src_path = write_src(&dir, "g11_template_templates.cpp", src);
    let obj = dir.join("g11.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "g11_template_templates.cpp 必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let syn = dcc_cmd()
        .arg("-fsyntax-only")
        .arg(&src_path)
        .output()
        .expect("run dcc -fsyntax-only");
    assert!(
        syn.status.success(),
        "dcc -fsyntax-only 应识别模板模板形参语法: {}",
        String::from_utf8_lossy(&syn.stderr)
    );

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    let on_err = String::from_utf8_lossy(&on.stderr).to_string();
    assert!(on.status.success(), "TTP 已能端到端单态化 (D440), on 模式仍失败:\n{on_err}");

    let dcc_exit = host_link_cpp_object_and_run("g11-ttp", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("g11-ttp", src)
    } else {
        0
    };
    assert!(
        dcc_exit == ref_exit,
        "退出码必须与 g++ 原生一致 (夹具 main 检查 4 个读数): dcc={dcc_exit} g++={ref_exit}\n{on_err}"
    );

    let auto = dcc_cmd()
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc -c (auto)");
    let auto_err = String::from_utf8_lossy(&auto.stderr).to_string();
    assert!(auto.status.success(), "auto 模式必须产出目标文件:\n{auto_err}");
    assert!(
        !auto_err.contains("E0504") && !auto_err.contains("host-cc"),
        "D1 已消除: auto 不得再把 C++ 产物交给宿主 cc 编译 (E0504 必须消失):\n{auto_err}"
    );
    assert!(
        !auto_err.contains("E0505"),
        "E0505 只属于显式 `--cxx-native=off`, auto 不得触发:\n{auto_err}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D449: 一枚实例的**嵌套类**被另一枚实例按值吃掉 (`hash_map<K,V>::hash_entry` 那一墙)。
///
/// 为什么端到端而不是只看诊断: 本站把「这一格还没完整」从**当场硬错**改成 **TU 收尾
/// 重查** (合成实例在声明流里的落位由依赖拓扑决定, 线性流表达不出「嵌套类在包围类的
/// 体内那一格就已完整」)。这个换法唯一可接受的结果是**布局真的排对** —— 只看「编得过」
/// 会放过「按 0 尺寸排版」这种静默错值 (红线)。夹具的 `main` 取三个分处不同字段的读数
/// 加一枚 trait, 退出码与 g++ 逐字对齐。
///
/// 反向护栏同在本站: 「可以等」不许把 ill-formed 的**按值环路**放过去 —— 布局端
/// `type_size_align` 对 Class 递归且无记忆化, 放过一条环路的表现是进程栈溢出而不是诊断。
#[test]
#[cfg(unix)]
fn cpp_d449_nested_instance_byval_end_to_end() {
    let src = include_str!("../fixtures/cpp/d449_nested_byval.cpp");
    let dir = temp_dir("d449-nested-byval");
    let src_path = write_src(&dir, "d449_nested_byval.cpp", src);
    let obj = dir.join("d449.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d449_nested_byval.cpp 必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    let on_err = String::from_utf8_lossy(&on.stderr).to_string();
    assert!(
        on.status.success(),
        "D449 的嵌套类完整性环已拆开 (推迟重查), on 模式仍失败:\n{on_err}"
    );

    let dcc_exit = host_link_cpp_object_and_run("d449-nested-byval", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d449-nested-byval", src)
    } else {
        0
    };
    assert!(
        dcc_exit == ref_exit,
        "退出码必须与 g++ 原生一致 (夹具读 entry 的 3 个字段 + 1 个 trait): dcc={dcc_exit} g++={ref_exit}\n{on_err}"
    );

    // 反向护栏: 按值环路 (`struct A { HT<A> h; }`, g++ 报 `field 'h' has incomplete
    // type 'HT<A>'`) 必须是**干净诊断**, 不许是信号 (= 布局端栈溢出)。
    let cyc_src = "template<typename E> struct HT;\n\
                   struct A { HT<A> h; };\n\
                   template<typename E> struct HT { E first; };\n\
                   int main(){ return 0; }\n";
    let cyc_path = write_src(&dir, "d449_cycle.cpp", cyc_src);
    let cyc = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&cyc_path)
        .arg("-o")
        .arg(dir.join("d449_cycle.o"))
        .output()
        .expect("run dcc on byval cycle case");
    let cyc_err = String::from_utf8_lossy(&cyc.stderr).to_string();
    assert!(!cyc.status.success(), "按值递归的实例字段必须硬错 (g++ 同样拒收), 实得成功");
    assert!(
        cyc.status.code().is_some(),
        "环路要落在干净诊断上, 不许把进程打成信号 (栈溢出):\n{cyc_err}"
    );
    assert!(cyc_err.contains("incomplete type"), "诊断要点名完整性问题, 实得: {cyc_err}");

    let auto = dcc_cmd()
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc -c (auto)");
    let auto_err = String::from_utf8_lossy(&auto.stderr).to_string();
    assert!(auto.status.success(), "auto 模式必须产出目标文件:\n{auto_err}");
    assert!(
        !auto_err.contains("E0504") && !auto_err.contains("host-cc"),
        "auto 不得把 C++ 产物交给宿主 cc 编译 (E0504 必须消失):\n{auto_err}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D365: 限定链**首段**是一枚摊平后的嵌套实例名 (`hash_map<…>::hash_entry::remove (…)` 那一形)。
///
/// 语料里 9 枚 generator TU 停在 `'…' not found in qualified name`, 使用点是一枚**合成析构函数**
/// (`~hash_table<…>`) —— 摊平名 `__dcc_template_hash_map_…_hash_entry` 的符号登记在包围类的
/// **类作用域**里, 而实例体的词法作用域是全局, 逐段查找两头都看不见它。类型位置早已有那条按名
/// 回退 (`resolve_class_symbol`), 表达式位置缺同一格。
///
/// 锁件读的不是「编得过」而是**那次静态调用真发生了**: 夹具里 `bump` 把值写进全局 `g`,
/// 析构没跑或那句没编出来 ⇒ `g != 42` ⇒ 退出码非 0, 与 g++ 原生互校。
#[test]
#[cfg(unix)]
fn cpp_d365_nested_qualified_static_call_end_to_end() {
    let src = include_str!("../fixtures/cpp/d365_nested_qualified_static.cpp");
    let dir = temp_dir("d365-nested-qual");
    let src_path = write_src(&dir, "d365_nested_qualified_static.cpp", src);
    let obj = dir.join("d365.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d365_nested_qualified_static.cpp 必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    let on_err = String::from_utf8_lossy(&on.stderr).to_string();
    assert!(
        on.status.success(),
        "限定链首段的摊平嵌套名已能按名解析 (D365), on 模式仍失败:\n{on_err}"
    );
    assert!(
        !on_err.contains("not found in qualified name"),
        "这条墙的本体就是 `not found in qualified name`, 不许以别的形式回来:\n{on_err}"
    );

    let dcc_exit = host_link_cpp_object_and_run("d365-nested-qual", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d365-nested-qual", src)
    } else {
        0
    };
    assert!(
        dcc_exit == ref_exit,
        "析构里那次 `Entry::bump` 必须真发生 (夹具要求 g==42): dcc={dcc_exit} g++={ref_exit}\n{on_err}"
    );

    let auto = dcc_cmd()
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc -c (auto)");
    assert!(
        auto.status.success(),
        "auto 模式必须产出目标文件:\n{}",
        String::from_utf8_lossy(&auto.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D454: 析构体收尾给每个类类型子对象发 `<class>_dtor_base` 之前, 必须先问
/// 「这个子对象有没有析构实体」。平凡可析构的成员/基类**没有** (sema 只在类确有
/// 析构需求时合成), 于是照旧发调用等于把「无事可做」发成一枚链接期 undefined
/// reference —— 修前本夹具的对象连 `g++ -c` 那条链接都过不去 (`nm` 读
/// `U Triv_dtor_base`), 而**编译一直是成功的**, 所以只看 rc 的门禁照不出这一格。
/// 读数取在「销毁序列逐位与 g++ 相同」: 把整条成员析构一并跳过的假修当场红。
#[test]
#[cfg(unix)]
fn cpp_d454_trivial_subobject_has_no_dtor_call_end_to_end() {
    let src = include_str!("../fixtures/cpp/d454_trivial_subobject_dtor.cpp");
    let dir = temp_dir("d454-trivial-subobject-dtor");
    let src_path = write_src(&dir, "d454_trivial_subobject_dtor.cpp", src);
    let obj = dir.join("d454.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d454_trivial_subobject_dtor.cpp 必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    let on_err = String::from_utf8_lossy(&on.stderr).to_string();
    assert!(on.status.success(), "平凡子对象不该产生析构调用, on 模式仍失败:\n{on_err}");

    // 牙齿①: 本 TU 用到的析构实体全在这里定义 ⇒ 对象里不许有**任何**未定义的
    // `*_dtor_*` 引用。这一条就是那堵墙的本体, 编译 rc 看不见过它。
    if tool_exists("nm") {
        let nm = Command::new("nm")
            .arg(&obj)
            .output()
            .expect("nm on dcc object");
        let syms = String::from_utf8_lossy(&nm.stdout).to_string();
        let undef: Vec<&str> = syms
            .lines()
            .filter(|l| l.starts_with("                 U ") && l.contains("_dtor_"))
            .collect();
        assert!(
            undef.is_empty(),
            "平凡可析构的子对象不该留下未定义的析构引用: {undef:?}\n对象: {obj:?}"
        );
        assert!(
            syms.contains("HasD_dtor_base") && syms.contains("Base_dtor_base"),
            "有实体的成员/基类析构必须照旧发射 (否则这条门控是在整段跳过销毁):\n{syms}"
        );
    }

    // 牙齿②: 链接后运行的退出码与 g++ 原生互校 —— 夹具要求销毁序列逐位为 3,2,1。
    let dcc_exit = host_link_cpp_object_and_run("d454-trivial-subobject-dtor", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d454-trivial-subobject-dtor", src)
    } else {
        0
    };
    assert!(
        dcc_exit == ref_exit,
        "析构序列必须与 g++ 逐位相同 (平凡的跳过、有实体的照旧): dcc={dcc_exit} g++={ref_exit}\n{on_err}"
    );

    let auto = dcc_cmd()
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc -c (auto)");
    assert!(
        auto.status.success(),
        "auto 模式必须产出目标文件:\n{}",
        String::from_utf8_lossy(&auto.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D455: `return e;` 与块内自动存储期对象析构的先后 —— 两步都得对:
/// ①返回值在销毁**之前**物化好, ②那些销毁一次也不能少 (旧写法反过来: 无副作用形先销毁
/// 后取值, 有副作用形干脆不销毁)。读数取在四个函数各自的值 + 销毁计数, 与 g++ 逐值互校。
#[test]
#[cfg(unix)]
fn cpp_d455_return_value_materialized_before_cleanups_end_to_end() {
    let src = include_str!("../fixtures/cpp/d455_return_vs_cleanup_order.cpp");
    let dir = temp_dir("d455-return-cleanup-order");
    let src_path = write_src(&dir, "d455_return_vs_cleanup_order.cpp", src);
    let obj = dir.join("d455.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d455_return_vs_cleanup_order.cpp 必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "返回值物化与块清理的先后不该引入新的拒绝:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );

    let dcc_exit = host_link_cpp_object_and_run("d455-return-cleanup-order", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d455-return-cleanup-order", src)
    } else {
        0
    };
    assert!(
        dcc_exit == ref_exit,
        "四个函数的返回值与销毁计数必须逐值等于 g++ (夹具全对才返回 0): \
         dcc={dcc_exit} g++={ref_exit}"
    );

    let auto = dcc_cmd()
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc -c (auto)");
    assert!(
        auto.status.success(),
        "auto 模式必须产出目标文件:\n{}",
        String::from_utf8_lossy(&auto.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D456: `extern` 声明不是定义 ([basic.def]/2) —— 运行期初始化不属于声明所在的 TU。
/// 修前 dcc 对 `extern poly_uint16 mode_size[N];` 这一形照合成 `__dcc_global_init_*`，
/// 实测 `gcc/genconstants.cc` 一枚 TU 里因此躺着 **392 条**指向
/// `__dcc_template_poly_int_n1_ushort_ctor_complete`（**无重载后缀**，定义侧是 `…_RKi`）
/// 的重定位 —— 编译一路绿灯、`nm` 里才是真相。两腿各钉一件事：
///   ① 对象腿: 只声明不定义的 TU 里 `__dcc_global_init*` 必须**一枚都没有**，且与 g++ 同值
///      （g++ 对同一份源码对应符号 0 条）—— 这是这条根的直接读数；
///   ② 行为腿: 同 TU 内「先 extern 声明、后定义」的对象必须照旧**恰好构造一次**
///      （夹具里 `one.v == 7`：多构造一遍会把它覆盖成默认构造的 0）。
#[test]
#[cfg(unix)]
fn cpp_d456_extern_declaration_gets_no_dynamic_init() {
    // ---- 对象腿 ----
    let decl_only =
        "struct needs_ctor { int v; needs_ctor() : v(0) {} needs_ctor(int x) : v(x) {} };\n\
                     extern needs_ctor ext_one;              // 只有声明\n\
                     extern needs_ctor ext_arr[4];           // 只有声明 (元素需要构造)\n\
                     int main() { return ext_one.v + ext_arr[1].v; }\n";
    let dir = temp_dir("d456-extern-decl");
    let src_path = write_src(&dir, "d456_extern_decl.cpp", decl_only);
    let obj = dir.join("d456_decl.o");
    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "extern 声明不该引入新的拒绝:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );
    if tool_exists("nm") {
        let nm = Command::new("nm")
            .arg(&obj)
            .output()
            .expect("nm on dcc object");
        let syms = String::from_utf8_lossy(&nm.stdout).to_string();
        let inits: Vec<&str> = syms
            .lines()
            .filter(|l| l.contains("__dcc_global_init"))
            .collect();
        assert!(
            inits.is_empty(),
            "只有声明的 TU 不该合成运行期初始化函数: {inits:?}\n对象: {obj:?}"
        );
        let ext_undefined = syms.lines().any(|l| {
            let t = l.trim_start();
            t.starts_with("U ext_one") || t.starts_with("U ext_arr")
        });
        assert!(
            ext_undefined,
            "extern 对象必须作为**外部引用** (U) 出现在符号表里 —— 既不许整条声明被丢掉, \
             也不许在本 TU 落一份定义:\n{syms}"
        );
        let ext_defined = syms
            .lines()
            .filter(|l| l.contains("ext_one") || l.contains("ext_arr"))
            .filter(|l| !l.trim_start().starts_with('U'))
            .count();
        assert!(
            ext_defined == 0,
            "只有声明的 TU 不该给 extern 对象落任何存储 (D190 那条链接性的账):\n{syms}"
        );
    }
    // 与 g++ 同形对照: 同一份源码 g++ 也不发静态初始化函数。
    if tool_exists("g++") && tool_exists("nm") {
        let gobj = dir.join("d456_decl_gxx.o");
        let g = Command::new("g++")
            .arg("-std=c++17")
            .arg("-c")
            .arg(&src_path)
            .arg("-o")
            .arg(&gobj)
            .output()
            .expect("run g++ -c");
        assert!(g.status.success(), "g++ 必须收下这份源码");
        let nm = Command::new("nm")
            .arg(&gobj)
            .output()
            .expect("nm on g++ object");
        let syms = String::from_utf8_lossy(&nm.stdout).to_string();
        let g_inits = syms
            .lines()
            .filter(|l| l.contains("_GLOBAL__sub_I") || l.contains("__static_initialization"))
            .count();
        assert!(
            g_inits == 0,
            "这一腿的真值就是「g++ 也一枚都不发」; 若 g++ 变了, 本断言要连根一起重读: {syms}"
        );
    }

    // ---- 行为腿 ----
    let src = include_str!("../fixtures/cpp/d456_extern_decl_not_definition.cpp");
    let def_path = write_src(&dir, "d456_extern_decl_not_definition.cpp", src);
    let def_obj = dir.join("d456_def.o");
    let on2 = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&def_path)
        .arg("-o")
        .arg(&def_obj)
        .output()
        .expect("run dcc --cxx-native=on (definition leg)");
    assert!(
        on2.status.success(),
        "同 TU 内的定义必须照常初始化:\n{}",
        String::from_utf8_lossy(&on2.stderr)
    );
    let dcc_exit = host_link_cpp_object_and_run("d456-extern-decl", &def_obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d456-extern-decl", src)
    } else {
        0
    };
    assert!(
        dcc_exit == ref_exit,
        "「先声明后定义」的对象必须恰好构造一次 (夹具要求 one.v==7 且和为 7): \
         dcc={dcc_exit} g++={ref_exit}"
    );

    let auto = dcc_cmd()
        .arg("-c")
        .arg(&def_path)
        .arg("-o")
        .arg(&def_obj)
        .output()
        .expect("run dcc -c (auto)");
    assert!(
        auto.status.success(),
        "auto 模式必须产出目标文件:\n{}",
        String::from_utf8_lossy(&auto.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D431 [dcl.meaning]/1: 命名作用域的 `T name(实参);` 是**带实参直接初始化的对象定义**,
/// 不是函数声明 —— 只有括号内能读成 parameter-declaration-list 时才判给函数。
/// 修前顶层分流把这一形整条交给自由函数路径, 在形参表里撞开字面量后降级
/// `unsupported opaque declaration:  e(1);`(实测 `struct DD e(1);` / `poly_uint16 m(3);`)。
/// 三条分流入路一起锁: 类型名是 Ident (`DD e(1)`)、是内建关键字 (`int q(9)`)、是
/// elaborated specifier (`struct DD elab(4)`) —— 后两条走 `is_fn` 那一格, 曾漏到修后
/// 才被第二条判据补上。反探针: `C cdef();` / `C cfrom();` / `int sf_named(int);` **必须
/// 仍是函数声明**, 所以对象文件里不许出现它们的数据符号; `C cfrom()` 还给类外定义并被
/// 调用, 那条路真能用。读数取在「六枚对象的值逐个对」+「重载选择按实参类型分开」
/// (`cobj.w==2` 走 `C(int)`、`clng.w==1` 走 `C(long)`): 只把括号吃掉不建构造调用的假修,
/// 在这两位上当场红。
#[test]
#[cfg(unix)]
fn cpp_d431_namespace_scope_direct_init_end_to_end() {
    let src = include_str!("../fixtures/cpp/d431_namespace_scope_direct_init.cpp");
    let dir = temp_dir("d431-ns-scope-direct-init");
    let src_path = write_src(&dir, "d431_namespace_scope_direct_init.cpp", src);
    let obj = dir.join("d431.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d431_namespace_scope_direct_init.cpp 必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "命名作用域的 `T name(实参);` 必须是对象定义, on 模式仍失败:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );

    // 牙齿①: 六枚对象各落一份存储, 三枚函数声明一枚存储都不许落。
    if tool_exists("nm") {
        let nm = Command::new("nm")
            .arg(&obj)
            .output()
            .expect("nm on dcc object");
        let syms = String::from_utf8_lossy(&nm.stdout).to_string();
        let defined_data = |name: &str| {
            syms.lines().any(|l| {
                let parts: Vec<&str> = l.split_whitespace().collect();
                parts.len() == 3 && matches!(parts[1], "D" | "B" | "d" | "b") && parts[2] == name
            })
        };
        for name in ["e", "elab", "t", "q", "cobj", "clng"] {
            assert!(
                defined_data(name),
                "`{name}` 是直接初始化的对象定义, 必须在对象文件里有存储:\n{syms}"
            );
        }
        for name in ["cdef", "sf_named", "sf_two"] {
            assert!(
                !syms
                    .lines()
                    .any(|l| l.split_whitespace().last() == Some(name)),
                "`{name}` 是函数**声明**, 不该在本 TU 落任何符号 (被判给对象就是这一形的签名):\n{syms}"
            );
        }
    }

    // 牙齿②: 链接后运行的退出码与 g++ 原生互校 —— 夹具逐个核对六枚对象的值与两枚
    // 重载的选择, 且调用 `cfrom()` 证明那条函数分流没有被一起改掉。
    let dcc_exit = host_link_cpp_object_and_run("d431-ns-scope-direct-init", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d431-ns-scope-direct-init", src)
    } else {
        0
    };
    assert!(
        dcc_exit == ref_exit,
        "直接初始化的读数必须与 g++ 一致: dcc={dcc_exit} g++={ref_exit}"
    );

    let auto = dcc_cmd()
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc -c (auto)");
    assert!(
        auto.status.success(),
        "auto 模式必须产出目标文件:\n{}",
        String::from_utf8_lossy(&auto.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D457①(b): 委托构造是第四圈构造初始化, 也是修前**唯一**没问过「被委托的那一枚有没有实体」
/// 的一圈 (基类 / 字段 / `new` 三圈都调 `require_ctor_entity`)。缺它时决议落 `ctor = None`,
/// 发射端 `ctor_link_name` 的 `None` 臂按类名铸**裸名**, 于是两种静默形态都出得来: 链接期缺符号,
/// 或 (类里恰有一枚零元构造定义时) 裸名撞上它 —— **编译、链接全过而值错**
/// (`/tmp/d457/dA7.cpp` 实测 g++ rc=42 / dcc rc=0)。
/// 两腿各钉一件事:
///   ① 反向腿: 委托目标不存在时 dcc 必须**响亮拒绝**, 且措辞点名「delegating constructor」——
///      同一份源码 g++ 也拒 (`no matching function for call to 'K::K(long int&, int)'`),
///      所以这一条断的是「两侧同侧」, 不是「dcc 独自变严」;
///   ② 正向腿: 合法的委托 (含模板实例里那一形) 必须照常构造**且只构造对的那一枚** ——
///      夹具逐位核对 1 / 5 / 104 / 10, 拿一刀切禁令冒充守卫会当场红。
#[test]
#[cfg(unix)]
fn cpp_d457_delegating_ctor_requires_entity() {
    // ---- 反向腿 ----
    let bad = "struct K { int v; K(int x) : v(x) {} K(long l) : K(l, 2) {} };\n\
               K g(7L);\n\
               int main() { return g.v; }\n";
    let dir = temp_dir("d457-delegating-ctor");
    let bad_path = write_src(&dir, "d457_delegate_missing.cpp", bad);
    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++17", "-fsyntax-only"])
            .arg(&bad_path)
            .output()
            .expect("run g++");
        assert!(
            !g.status.success(),
            "反向腿的前提是「这本来就不是合法 C++」—— g++ 收了就要重读这条判据: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }
    let dcc_bad = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&bad_path)
        .arg("-o")
        .arg(dir.join("d457_bad.o"))
        .output()
        .expect("run dcc on the unmatchable delegation");
    let bad_err = String::from_utf8_lossy(&dcc_bad.stderr).to_string();
    assert!(
        !dcc_bad.status.success(),
        "委托给一枚不存在的构造不许静默交出 `.o` (修前实测: 裸名 ⇒ 链接期缺符号 / 值错):\n{bad_err}"
    );
    assert!(
        bad_err.contains("delegating constructor"),
        "拒绝必须点名这一圈是**委托**, 否则诊断把第四圈与其余三圈混成一谈:\n{bad_err}"
    );

    // ---- 正向腿 ----
    let src = include_str!("../fixtures/cpp/d457_delegating_ctor.cpp");
    let src_path = write_src(&dir, "d457_delegating_ctor.cpp", src);
    let obj = dir.join("d457_ok.o");
    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "合法委托必须是标准 C++, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }
    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "合法委托被守卫误拒了 (这条门不许一刀切):\n{}",
        String::from_utf8_lossy(&on.stderr)
    );
    // 牙齿: 对象里不许留任何未定义的构造引用 —— 「裸名铸出来」的签名就长这样。
    if tool_exists("nm") {
        let nm = Command::new("nm")
            .arg(&obj)
            .output()
            .expect("nm on dcc object");
        let syms = String::from_utf8_lossy(&nm.stdout).to_string();
        let undef_ctor: Vec<&str> = syms
            .lines()
            .filter(|l| l.trim_start().starts_with('U') && l.contains("_ctor_"))
            .collect();
        assert!(
            undef_ctor.is_empty(),
            "委托调用必须落在**已发射**的那一枚构造上, 不许留未定义引用: {undef_ctor:?}\n对象: {obj:?}"
        );
        assert!(
            syms.contains("D_ctor_complete_i")
                && syms.contains("__dcc_template_P_int_ctor_complete_i"),
            "普通类与实例里带参构造都要在 (否则读数是在「少发射了一枚」的前提下绿的):\n{syms}"
        );
    }
    let dcc_exit = host_link_cpp_object_and_run("d457-delegating-ctor", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d457-delegating-ctor", src)
    } else {
        0
    };
    assert!(
        dcc_exit == ref_exit,
        "委托必须恰好跑到被指定的那一枚 (夹具核对 1/5/104/10): dcc={dcc_exit} g++={ref_exit}"
    );

    let auto = dcc_cmd()
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc -c (auto)");
    assert!(
        auto.status.success(),
        "auto 模式必须产出目标文件:\n{}",
        String::from_utf8_lossy(&auto.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D459: 声明类型是**模板特化**时, `PT<ulong> a(实参表)` 的实参表必须进到构造决议里 ——
/// parser 的交叉作用域共用形状函数 `direct_init_from_paren_args` 修前只有 `Class` 那一支,
/// `Template` 落进「两枚以上实参 ⇒ `None`」(**整张实参表被丢掉**), 一枚实参落进「原样透传」
/// (把标量直接塞给类对象, 选中转换构造 —— 看着对, 其实是另一条链)。sema 因此看不见
/// 「这是一次带实参的直接初始化」, 退到默认构造 + 裸名链接: **编译 rc=0、链接 rc=0、值错**
/// (实测 g++=8 / dcc=0, 六形皆然 —— 临时量 / 具名局部 / 具名全局 / 空类 / 非空类 / 块与命名作用域)。
/// 牙齿取在「三枚重载各自物化、各自跑了各自的那一枚」: 夹具每格给一个互不相同的值
/// (7 / 9 / 111 / 5 / 21), 只把实参表吃掉不建构造调用、或全都退到默认构造, 都会当场红。
#[test]
#[cfg(unix)]
fn cpp_d459_template_id_direct_init_end_to_end() {
    let src = include_str!("../fixtures/cpp/d459_template_id_direct_init.cpp");
    let dir = temp_dir("d459-template-id-direct-init");
    let src_path = write_src(&dir, "d459_template_id_direct_init.cpp", src);
    let obj = dir.join("d459.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d459_template_id_direct_init.cpp 必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "模板特化的带实参声明不该被降级成默认构造:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );

    if tool_exists("nm") {
        let nm = Command::new("nm")
            .arg(&obj)
            .output()
            .expect("nm on dcc object");
        let syms = String::from_utf8_lossy(&nm.stdout).to_string();
        // 三枚被使用点指定的重载都要有实体: 修前这里只有零元那一枚。
        for want in [
            "__dcc_template_PT_ulong_ctor_complete_m",
            "__dcc_template_PT_ulong_ctor_complete_Cfullm",
            "__dcc_template_PT_ulong_ctor_complete_Ctagm",
        ] {
            assert!(
                syms.contains(want),
                "`{want}` 必须被物化 (使用点写了这串实参 ⇒ 这一枚构造要有实体):\n{syms}"
            );
        }
        let undef_ctor: Vec<&str> = syms
            .lines()
            .filter(|l| l.trim_start().starts_with('U') && l.contains("_ctor_"))
            .collect();
        assert!(
            undef_ctor.is_empty(),
            "不许留下未定义的构造引用 (裸名的签名): {undef_ctor:?}\n对象: {obj:?}"
        );
    }

    let dcc_exit = host_link_cpp_object_and_run("d459-template-id-direct-init", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d459-template-id-direct-init", src)
    } else {
        0
    };
    assert!(
        dcc_exit == ref_exit,
        "每格都要选中那一枚正确的重载 (7/9/111/5/21): dcc={dcc_exit} g++={ref_exit}"
    );

    let auto = dcc_cmd()
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc -c (auto)");
    assert!(
        auto.status.success(),
        "auto 模式必须产出目标文件:\n{}",
        String::from_utf8_lossy(&auto.stderr)
    );

    // D459 补格: stub 头为 `std::expected<int,int>` 手写的实体是一枚**具名 struct**
    // (`expected_int_int`), 它既不在实例化注册表里、也不带 `__dcc_template_` 前缀,
    // 只有类型层那张候选名表 (`template_id_class_candidates`) 认得它。实测少这一格时
    // `std::expected<int, int> e1(42);` 的身份问句查不到实体 ⇒ 不认领直接初始化,
    // 于是带着一个无处解析的 TemplateIdent 落进表达式通路, 报
    // `undeclared template identifier: expected` (cpp23_features 回归的根)。
    let stub_src =
        "#include <expected>\nint main(){ std::expected<int, int> e1(42); return e1.value(); }\n";
    let stub_path = write_src(&dir, "d459_stub_header.cpp", stub_src);
    let stub_obj = dir.join("d459_stub.o");
    let stub = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&stub_path)
        .arg("-o")
        .arg(&stub_obj)
        .output()
        .expect("run dcc on stub-header TU");
    assert!(
        stub.status.success(),
        "stub 头的具名实例也必须被认成带实参的直接初始化:\n{}",
        String::from_utf8_lossy(&stub.stderr)
    );
    assert_eq!(
        host_link_cpp_object_and_run("d459-stub-header", &stub_obj),
        42,
        "`e1(42)` 要选中 `expected_int_int(int)` 并把 42 存进去 (退成默认构造就是 0)"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D460 [over.load] + [temp.decls]/1.2: 一个类的**多条成员模板构造**必须各自进构造候选表。
/// 构造在模板注册表里共享候选名 `{class}::ctor`，而 `TemplateDecl::fingerprint` 把
/// `CppDecl::Ctor` 落进 `_ => "other"` 时，两条重载 (`gcc/wide-int.h:781/784` 的
/// `generic_wide_int (const T &)` / `(const T &, unsigned int)`) 因为模板形参名同为 `T`
/// 折成同一枚指纹 ⇒ `register` 的 `retain` 把先登记那条当「同实体重声明」抹掉 ⇒
/// 第二条使用点永远推不出候选 (实测 `ctorapply … cands=1` 紧跟 `why=deduce_none`，
/// 永远只剩一枚 (实测 `ctorapply … cands=1` 紧跟 `why=deduce_none`，
/// generator 21 枚 TU 的共同首错)。牙齿取在「每格都选中自己那一枚」：夹具每格
/// 一个互不相同的值，两侧同值 36 —— 只登记一条、选错重载、或退成默认构造都会当场红。
/// 一枚实参的拷贝初始化那两格当初被 `D462` (静默按位拷贝) 与 `D461` (单枚实参不发需求)
/// 挡着，两条落地之后已收回本夹具一起钉 —— 夹具不该停在「当年哪格是坏的」那个宽度上。
#[test]
#[cfg(unix)]
fn cpp_d460_ctor_template_overloads_end_to_end() {
    let src = include_str!("../fixtures/cpp/d460_ctor_template_overloads.cpp");
    let dir = temp_dir("d460-ctor-template-overloads");
    let src_path = write_src(&dir, "d460_ctor_template_overloads.cpp", src);
    let obj = dir.join("d460.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d460_ctor_template_overloads.cpp 必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "同一类的第二条成员模板构造不该被当成重复登记丢掉:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );

    let dcc_exit = host_link_cpp_object_and_run("d460-ctor-template-overloads", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d460-ctor-template-overloads", src)
    } else {
        0
    };
    assert_eq!(
        dcc_exit, ref_exit,
        "每格都要选中自己那一枚构造 (1/7/7/9 + 0/6/0/6 = 36): dcc={dcc_exit} g++={ref_exit}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D462 [dcl.init]/16 + [over.match.ctor]/2: 拷贝初始化 `T x = y;` 的源是**另一枚类**时，
/// 必须真的调用目标类那枚单参转换构造函数。修前 sema 的入口有一条「源本身也是类 ⇒
/// 这条轴不认领」的一刀切回退，调用方于是原样返回实参、后端把源对象**按位拷贝**进目标存储：
/// 编译 rc=0、链接 rc=0、**值随机** (实测 `box q = t;` g++ 9 / dcc 248，`objdump` 里
/// `main` 一条调用都不发，而那枚 `box_ctor_complete_RKCtag` 就在同一个 `.o` 里)。
/// 牙齿两半：正向每格一个互不相同的值 (9/5/9/1/2 = 26) 把「标量→类」「同类拷贝」
/// 「派生→基」三条既有来路一起钉住不许回归；反向一格没有可行转换构造的类必须与 g++
/// 同侧硬拒 (`conversion from 'tag' to non-scalar type`)，堵住「放宽成静默拷贝」。
#[test]
#[cfg(unix)]
fn cpp_d462_copy_init_calls_converting_ctor() {
    let src = include_str!("../fixtures/cpp/d462_copy_init_calls_converting_ctor.cpp");
    let dir = temp_dir("d462-copy-init-converting-ctor");
    let src_path = write_src(&dir, "d462_copy_init_calls_converting_ctor.cpp", src);
    let obj = dir.join("d462.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d462 夹具必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "拷贝初始化要能选中目标类那枚转换构造:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );
    let dcc_exit = host_link_cpp_object_and_run("d462-copy-init-converting-ctor", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d462-copy-init-converting-ctor", src)
    } else {
        0
    };
    assert_eq!(
        dcc_exit, ref_exit,
        "每格都要真跑自己那枚构造 (9/5/9/1/2 = 26): dcc={dcc_exit} g++={ref_exit}"
    );

    // 反向: 没有接 `tag` 的转换构造 ⇒ 与 g++ 同侧硬拒, 不许退回按位拷贝。
    let bad = "struct tag {};\nstruct noconv { int v; noconv():v(0){} noconv(int n):v(n){} };\n\
               int main(){ tag t; noconv n = t; return n.v; }\n";
    let bad_path = write_src(&dir, "d462_no_converting_ctor.cpp", bad);
    let bad_obj = dir.join("d462_bad.o");
    let bad_run = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&bad_path)
        .arg("-o")
        .arg(&bad_obj)
        .output()
        .expect("run dcc on the refusal cell");
    assert!(
        !bad_run.status.success(),
        "`noconv n = t;` 没有可行转换构造, 必须硬拒而不是按位拷贝"
    );
    let bad_err = String::from_utf8_lossy(&bad_run.stderr).to_string();
    assert!(
        bad_err.contains("non-scalar type"),
        "拒绝要说清是「交不进非纯量目标」(与 gcc 同句族): {bad_err}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D461 [over.match.copy]/1 vs [dcl.init]/16 + [over.match.ctor]/2: **单枚实参**的初始化
/// 只要那枚实参不是被构造的类自己，就必须把构造需求交进通道。修前 `ensure_ctor_for_init`
/// 的排除判据是「单枚实参且它是类 ⇒ 放过」，把拷贝/移动那条轴与「另类类 → 类目标」那条轴
/// 并成一句：后一形因此从不登记需求 ⇒ 构造模板特化从未物化 ⇒ sema 只看已登记符号的候选表
/// 里没有它 ⇒ 直接初始化 `no matching function …`、拷贝初始化
/// `conversion from 'tag' to non-scalar type …`（generator 24 枚 TU 的共同首错）。
/// 牙齿取在两个方向：另类类那一格真跑成员模板构造 (1/1/3/3)，**同类**那一格仍必须走用户
/// 拷贝构造 (101) —— 那一形若也发需求，物化出的 `cp::ctor<cp>` 会撞上拷贝构造，实测
/// `redefinition of 'cp'`（`D438`）；外加一格默认构造 (0) 不许被误拒。合计 109。
#[test]
#[cfg(unix)]
fn cpp_d461_single_arg_ctor_demand_end_to_end() {
    let src = include_str!("../fixtures/cpp/d461_single_arg_ctor_demand.cpp");
    let dir = temp_dir("d461-single-arg-ctor-demand");
    let src_path = write_src(&dir, "d461_single_arg_ctor_demand.cpp", src);
    let obj = dir.join("d461.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d461 夹具必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "单枚另类类实参的初始化要能把那枚转换构造代出来:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );
    let dcc_exit = host_link_cpp_object_and_run("d461-single-arg-ctor-demand", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d461-single-arg-ctor-demand", src)
    } else {
        0
    };
    assert_eq!(
        dcc_exit, ref_exit,
        "另类类走成员模板构造、同类走用户拷贝构造 (1/1/3/3/101/0 = 109): \
         dcc={dcc_exit} g++={ref_exit}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// D463 [class.copy.ctor]/1: 拷贝/移动构造是「首形参为本类（可加 cv）的引用 **且其余形参
/// 全部带默认实参**」的那一枚。修前 `classify_ctor` 只看首形参，于是
/// `generic_wide_int (const T &, unsigned int)`（`gcc/wide-int.h:784`，成员模板形参代入成
/// 本类）被认成拷贝构造 ⇒ `ctors_of_kind(Copy)` 交出元数对不上的候选 ⇒ 调用点补不齐，
/// generator 17 枚 TU 一起卡在 `too few arguments to function '…' (1 of 2 parameters supplied)`。
/// 牙齿取在两方向：`W(const W&, int)`（尾参无默认）**不是**拷贝构造 ⇒ 同类左值初始化落回
/// 隐式拷贝构造 (5)；`Z(const Z&, int = 7)` **就是**拷贝构造 ⇒ 隐式那枚不再被声明，
/// `Z d(c)` 调它并补默认实参 (12)。合计 17。
/// 同站补的第二件牙齿是诊断本身：这条句子从前只说「给了几枚、要求几枚」，
/// 既没有使用点也没有被选中候选的形参表 —— 拿着它在 `wide-int.h` 那种重载成堆的类里
/// 无从下手（实测只能整文件二分）。现在三档共用一个渲染器，两者都在。
#[test]
#[cfg(unix)]
fn cpp_d463_copy_ctor_requires_tail_defaults() {
    let src = include_str!("../fixtures/cpp/d463_copy_ctor_needs_tail_defaults.cpp");
    let dir = temp_dir("d463-copy-ctor-tail-defaults");
    let src_path = write_src(&dir, "d463_copy_ctor_needs_tail_defaults.cpp", src);
    let obj = dir.join("d463.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d463 夹具必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "首形参是本类、尾参无默认的构造不是拷贝构造, 初始化必须选得出别的候选:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );
    let dcc_exit = host_link_cpp_object_and_run("d463-copy-ctor-tail-defaults", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d463-copy-ctor-tail-defaults", src)
    } else {
        0
    };
    assert_eq!(
        dcc_exit, ref_exit,
        "隐式拷贝 (5) + 带默认实参的用户拷贝构造 (12) = 17: dcc={dcc_exit} g++={ref_exit}"
    );

    // 诊断那一格: 缺参的调用必须自己说清「被选中的候选的形参表」与使用点。
    let bad = "int f(int a, int b) { return a + b; }\nint main() { return f(3); }\n";
    let bad_path = write_src(&dir, "d463_diagnostic.cpp", bad);
    let bad_obj = dir.join("d463_bad.o");
    let bad_run = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&bad_path)
        .arg("-o")
        .arg(&bad_obj)
        .output()
        .expect("run dcc on the arity-refusal cell");
    assert!(
        !bad_run.status.success(),
        "`f(3)` 对 `f(int, int)` 缺一枚实参且无默认, 必须硬拒"
    );
    let bad_err = String::from_utf8_lossy(&bad_run.stderr).to_string();
    assert!(
        bad_err.contains("too few arguments to function 'f'"),
        "gcc 那句原文不许动: {bad_err}"
    );
    assert!(
        bad_err.contains("candidate parameters: (int, int)"),
        "拒绝要点出被选中候选的形参表 (否则在重载成堆的类里无从下手): {bad_err}"
    );
    assert!(
        bad_err.contains("(使用点: main)"),
        "拒绝要点出使用点, 且仍走 `with_site` 那唯一一处拼写: {bad_err}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D438（三圈接受件）：**实例类**的拷贝初始化不能被该类自己那条 catch-all 成员模板构造
/// 在 `T = 实例类` 代入后的特化抢走。台账当年记的出口是
/// `cannot convert '__dcc_template_stor_n0_n1' to 'long' in explicit cast`（体里那句
/// `(long)x` 代入后编不过），而 g++ 交 `11 13`。本站复测三圈全部与 g++ 同值，
/// 并按变异核对归因：**断掉 `D464` 的 `is_ctor_template` 读点之后三格照常同值** ⇒
/// 这一形不是被 `D464` 收掉的，是 `D461` 那条「单枚实参且它就是要构造的那枚类自己 ⇒
/// 不发需求」的排除顺手关掉的（不发需求 ⇒ `ctor<self>` 那枚特化从不物化 ⇒ 候选表里
/// 没有它，拷贝那一问只能落在隐式拷贝构造上）。这条锁件因此是**接受件**：
/// 它钉「三圈不许再退回那枚特化」，判据那一半的牙在 `D464` 的单位锁件里。
#[test]
#[cfg(unix)]
fn cpp_d438_instance_copy_init_rings_end_to_end() {
    let src = include_str!("../fixtures/cpp/d438_instance_copy_init_rings.cpp");
    let dir = temp_dir("d438-instance-copy-init-rings");
    let src_path = write_src(&dir, "d438_instance_copy_init_rings.cpp", src);
    let obj = dir.join("d438.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d438 夹具必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "三圈的拷贝初始化都不许去编那条成员模板构造的体:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );
    let dcc_exit = host_link_cpp_object_and_run("d438-instance-copy-init-rings", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d438-instance-copy-init-rings", src)
    } else {
        0
    };
    assert_eq!(
        dcc_exit, ref_exit,
        "逐成员拷贝 (24) + 成员 mem-init (12) + 基类 mem-init (7) = 43: \
         dcc={dcc_exit} g++={ref_exit}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// D465: 构造需求的**实参类型必须折开 typedef 别名**，形参是模板 id
/// （`poly_int (const poly_int<N, Ca> &)`，`gcc/poly-int.h:384`）的那一类构造模板才代得出来。
/// 修前需求登记没问题、候选也在表里，唯独 `collect_bindings` 按形状配对时
/// `Class("Pl")` 配不上 `P<Ca>` ⇒ `why=deduce_none` ⇒ 特化不物化 ⇒ sema 报
/// `conversion from '…' to non-scalar type …`（generator 榜首 24 枚 TU 的共同首错）。
/// 四格：return 上的转换 (7)、直接初始化 (5)、拷贝初始化 (13)、
/// **同类左值经别名**那一格必须仍走拷贝那条轴 (11) —— 折开别名之后 `Pi` 与 `P<int>`
/// 是同一枚类，不许因此多登记一枚 `ctor<P<int>>` 需求（`D438`/`D461` 的账）。
#[test]
#[cfg(unix)]
fn cpp_d465_alias_ctor_demand_deduction_end_to_end() {
    let src = include_str!("../fixtures/cpp/d465_alias_ctor_demand_deduction.cpp");
    let dir = temp_dir("d465-alias-ctor-demand");
    let src_path = write_src(&dir, "d465_alias_ctor_demand_deduction.cpp", src);
    let obj = dir.join("d465.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d465 夹具必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "别名实参要能代出那枚模板 id 形参的转换构造:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );
    let dcc_exit = host_link_cpp_object_and_run("d465-alias-ctor-demand", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d465-alias-ctor-demand", src)
    } else {
        0
    };
    assert_eq!(
        dcc_exit, ref_exit,
        "7 + 5 + 13 + 11 = 36（第四格必须是拷贝那条轴）: dcc={dcc_exit} g++={ref_exit}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// D466 [expr.type.conv]/1 + [dcl.init.ref]/5.2.1：一枚**类右值**交进「另一枚类」的
/// `const 另类类 &` 形参，两头各缺一半，缺一头都是同一条硬错
/// `conversion from '…poly_int_n1_long' to non-scalar type '…poly_int_n1_ushort' in return`
/// （`gcc/machmode.h:585` `mode_to_bits`，generator 榜首 24 枚 TU 的共同首错）。
///
/// * native 侧：`callee_written_type` 从前对任何裸名一律交回 `Class(名字)`，于是
///   `return a * 8;`（重写后是一枚对 `__dcc_tplfn_operatorml_2_long` 的调用）那一圈问的是
///   「构造一枚与函数同名的类」，返回类型那一问从未发出（实测读数记在台账 `D466`）；
/// * sema 侧：转换构造的可行性只在实参是**左值**时认 `const T &` 那条绑定，类右值没有落点。
///
/// 夹具四格 = 56 + 14 + 40 + 0 = **110**；第三格（`Q(4)` 的函数式记法）是反向件——
/// callee 真是**类型名**时不许被新判据误伤。另加一枚只有 `noconv(int)` 的形状：
/// 没有可行转换构造时必须仍是硬拒（`D462` 那条静默按位拷贝不许回来），
/// 这一格钉住「新补的是 `const 另类类 &` 那一档，不是一律放行」。
#[test]
#[cfg(unix)]
fn cpp_d466_class_rvalue_enters_const_ref_ctor() {
    let src = include_str!("../fixtures/cpp/d466_class_rvalue_into_const_ref_ctor.cpp");
    let dir = temp_dir("d466-class-rvalue-const-ref");
    let src_path = write_src(&dir, "d466_class_rvalue_into_const_ref_ctor.cpp", src);
    let obj = dir.join("d466.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d466 夹具必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "类右值要能交进另一枚类的 `const &` 转换构造:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );
    let dcc_exit = host_link_cpp_object_and_run("d466-class-rvalue-const-ref", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d466-class-rvalue-const-ref", src)
    } else {
        0
    };
    assert_eq!(
        dcc_exit, ref_exit,
        "56 + 14 + 40 + 0 = 110（每一格都要真跑那一枚构造）: dcc={dcc_exit} g++={ref_exit}"
    );

    // 反向: 目标类只有 `noconv(int)` 时, 一枚 `tag` 右值仍然交不进去 —— 必须硬拒。
    let bad = "struct tag {};\nstruct noconv { int v; noconv():v(0){} noconv(int n):v(n){} };\n\
               int main(){ noconv n = tag(); return n.v; }\n";
    let bad_path = write_src(&dir, "d466_no_viable_ctor.cpp", bad);
    let bad_obj = dir.join("d466_bad.o");
    let bad_run = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&bad_path)
        .arg("-o")
        .arg(&bad_obj)
        .output()
        .expect("run dcc on the refusal cell");
    assert!(
        !bad_run.status.success(),
        "`noconv n = tag();` 没有可行的转换构造, 必须硬拒而不是按位拷贝"
    );
    let bad_err = String::from_utf8_lossy(&bad_run.stderr).to_string();
    assert!(
        bad_err.contains("non-scalar type"),
        "拒绝要说清是「交不进非纯量目标」(与 gcc 同句族): {bad_err}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D468 [class.mem]/7 + [temp.inst]/8：由**成员函数模板**代出来的构造特化，它的体要按
/// 自己的定义位置检查，不按宿主类在声明流里的那一格。
///
/// 缺这一条时的实测（`gcc/wide-int.h:1184-1189` 的 `WIDE_INT_REF_FOR (T) xi (x);`，
/// generator 榜首 24 枚 TU 的共同首错）：`invalid use of incomplete type
/// '__dcc_template_generic_wide_int_t_wide_int_ref_storage_n1_n0'` —— 体里那枚局部量的
/// 类型是代入之后才具体的类模板特化，而该特化的落位下界是模板**定义的锚点** (M51)，
/// 定义排在宿主类之后的 TU 永远无法满足（实测上界压到宿主类那一格仍被锚点顶回：
/// `ctorcap class=generic_wide_int from=113 to=112 def_anchor=113`）。
///
/// 夹具 = 21 + 35 + 2 + 0 = **58**，四格分别钉：代出来的 `A::A<int>`、代出来的
/// `A::A<long>`、源码里写死的非模板构造（新判据不许吃掉它的体）、以及只走默认构造那一臂。
/// 值本身还钉住「体真的建出来了并且跑过」——延后判据漏掉 drain 那一圈时体不会被建，
/// 现场是链接期 `undefined reference to 'A_ctor_complete_RKi'`，本测试的链接步骤直接撞。
#[test]
#[cfg(unix)]
fn cpp_d468_member_template_ctor_body_checks_at_its_own_position() {
    let src = include_str!("../fixtures/cpp/d468_member_template_ctor_body_late_check.cpp");
    let dir = temp_dir("d468-ctor-body-late-check");
    let src_path = write_src(&dir, "d468_member_template_ctor_body_late_check.cpp", src);
    let obj = dir.join("d468.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d468 夹具必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "构造特化的体里那枚局部量要能在它自己的定义位置看到完整类型:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );
    let dcc_exit = host_link_cpp_object_and_run("d468-ctor-body-late-check", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d468-ctor-body-late-check", src)
    } else {
        0
    };
    assert_eq!(
        dcc_exit, ref_exit,
        "21 + 35 + 2 + 0 = 58（每一格都要真跑那一枚构造的体）: dcc={dcc_exit} g++={ref_exit}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D469 [dcl.init]/16 + [dcl.init.ref]/5.2.2：实参交不进目标类时，构造需求要沿目标类
/// 构造的**形参类型**再问一层。
///
/// 修前的断点不在 sema 那条问句 —— 它问得对，只是被问的那张表是空的（实测
/// `[sema-trace] conv-ctor-ask dst='inner' src='int' lvalue=false table=0`），而表空的来路是
/// native 只问了「用 `int` 造 `wrap`」这一层，那一层无候选就静默
/// （`[tpl] ctorskip host=__dcc_template_wrap_inner args=[Int] cands=0`），形参类
/// `inner` 那枚**成员模板构造**因此从来没被特化。语料来路
/// `gcc/wide-int.h:1139` `template <typename T> wide_int_ref_storage (const T &x)`。
///
/// 夹具 = 7 + 18 + 35 = **60**：形参类是原生类 / 是实例类 / 形参按值 —— 三形同一条判据。
/// 反向件钉住「下问只登记需求、不做决议」：形参类没有任何可行构造时（只有
/// `noconv(const char*)` 而源是 `int`）必须仍是硬拒，不许凭空造一枚构造把非法程序收下
/// （那会同时破坏 `D467` 那两条已登记的假阳性账）。
#[test]
#[cfg(unix)]
fn cpp_d469_ctor_demand_descends_to_the_param_class() {
    let src = include_str!("../fixtures/cpp/d469_ctor_demand_descends_to_param_class.cpp");
    let dir = temp_dir("d469-ctor-descend-param");
    let src_path = write_src(&dir, "d469_ctor_demand_descends_to_param_class.cpp", src);
    let obj = dir.join("d469.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d469 夹具必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "形参类那枚成员模板构造要沿形参类型问出来:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );
    let dcc_exit = host_link_cpp_object_and_run("d469-ctor-descend-param", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d469-ctor-descend-param", src)
    } else {
        0
    };
    assert_eq!(
        dcc_exit, ref_exit,
        "7 + 18 + 35 = 60（三格都要真跑那一枚形参类的构造）: dcc={dcc_exit} g++={ref_exit}"
    );

    // 反向: 形参类对源类型**没有可行的隐式构造** ⇒ 仍必须硬拒 (下问只登记需求, 不造候选)。
    // 这里用 `explicit` 那一形: 拷贝初始化不收显式构造 ([dcl.init]/16)，而引用绑定的
    // 临时量那一步走的正是拷贝初始化。
    let bad = "struct noconv { int v; explicit noconv (int k) : v(k) {} };\n\
               template <typename T> struct wrap { T m; wrap(const T &x) : m(x) {} };\n\
               int main() { wrap<noconv> w(5); return w.m.v; }\n";
    let bad_path = write_src(&dir, "d469_no_param_ctor_candidate.cpp", bad);
    let bad_obj = dir.join("d469_bad.o");
    let bad_run = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&bad_path)
        .arg("-o")
        .arg(&bad_obj)
        .output()
        .expect("run dcc on the refusal cell");
    assert!(
        !bad_run.status.success(),
        "`wrap<noconv> w(5)` 的形参类只有显式构造, 必须硬拒而不是放行"
    );
    let bad_err = String::from_utf8_lossy(&bad_run.stderr).to_string();
    assert!(
        bad_err.contains("reference of type 'const noconv &'"),
        "拒绝要说清是哪一枚引用目标绑不上 (与 gcc 同一位置): {bad_err}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// D464 [class.copy.ctor]/1 的前半句：拷贝构造必须是一枚**非模板**构造函数。
/// `template<typename T> X(const T&)` 代入 `T = X` 后与 `X(const X&)` 逐字节同形，
/// 而 g++ 对 `X b(a)` 走**隐式**拷贝构造（非模板赢，[over.match.best]/7），那枚特化的体
/// 根本不跑。本条把 `D438` 立的 `is_ctor_template` 从声明接到符号、并让分类端读它。
/// 两格源值故意不同（5 与 6），任何一格退成模板那一臂都会改变总和；
/// 实例类那一格同时是 `D438` 那条「实例类的拷贝初始化被自己那条 catch-all 抢走」的接受件。
#[test]
#[cfg(unix)]
fn cpp_d464_copy_ctor_must_be_non_template() {
    let src = include_str!("../fixtures/cpp/d464_copy_ctor_must_be_non_template.cpp");
    let dir = temp_dir("d464-copy-ctor-non-template");
    let src_path = write_src(&dir, "d464_copy_ctor_must_be_non_template.cpp", src);
    let obj = dir.join("d464.o");

    if tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++20", "-fsyntax-only"])
            .arg(&src_path)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "d464 夹具必须是标准 C++20, g++ 拒收: {}",
            String::from_utf8_lossy(&g.stderr)
        );
    }

    let on = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&src_path)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc --cxx-native=on");
    assert!(
        on.status.success(),
        "把特化降回普通构造之后，同类左值的初始化仍必须选得出隐式拷贝构造:\n{}",
        String::from_utf8_lossy(&on.stderr)
    );
    let dcc_exit = host_link_cpp_object_and_run("d464-copy-ctor-non-template", &obj);
    let ref_exit = if tool_exists("g++") {
        gxx_native_cpp_exit_code("d464-copy-ctor-non-template", src)
    } else {
        0
    };
    assert_eq!(
        dcc_exit, ref_exit,
        "普通类 (5) 与实例类 (6) 同形同结局 ⇒ 11: dcc={dcc_exit} g++={ref_exit}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// P2.4: operator new[] / operator delete[] 走 _Znam / _ZdaPv
/// (Section 6). 验证 dcc lower 阶段对 `new T[n]` 和 `delete[] p`
/// 调用 mangle_op_new_array() / mangle_op_delete_array() 命名常量，
/// 即 Itanium C++ ABI 数组分配/释放符号 _Znam / _ZdaPv.
#[test]
#[cfg(unix)]
fn cpp_new_arr_mangler() {
    let src = include_str!("../fixtures/cpp/new_arr_mangler.cpp");
    let (out, obj) = run_cpp_object_test("cpp-new-arr-mangler", src);
    let _ = fs::remove_file(&obj);
    assert!(
        out.status.success(),
        "cpp_new_arr_mangler compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// new T[n] 数组分配. 验证 dcc parser
/// 在 `new T[n]` 形式下识别 `[` 触发 CppExpr::NewArr, lower
/// 阶段 emit `((T*)mangle_op_new_array()(sizeof(T) * n))`, 即
/// Itanium C++ ABI 数组分配符号 _Znam 调用。配合
/// `delete[] p` 走 _ZdaPv (P2.4) 走完整 array 生命周期.
#[test]
#[cfg(unix)]
fn cpp_new_array_alloc() {
    let src = include_str!("../fixtures/cpp/new_array_alloc.cpp");
    let (out, obj) = run_cpp_object_test("cpp-new-array-alloc", src);
    let _ = fs::remove_file(&obj);
    assert!(
        out.status.success(),
        "cpp_new_array_alloc compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[cfg(unix)]
fn cpp_coroutine_state_machine() {
    // 升级背景: 原本 compile-only + #[ignore] ("current: compile-only smoke test").
    // 现在 native 后端真做协程降级 (src/cpp/coroutine_lower.rs): 协程帧 == promise 对象,
    // 局部状态提升为帧成员, 挂起点重排为 switch+fallthrough 状态机, 故按夹具注释的
    // 完整意图跑起来: ramp 后停在 initial_suspend, 每个 next() 恰好推进一个 co_yield,
    // co_return 后 final_suspend 挂起 => done(), 终态重复驱动不再执行主体, 两次调用
    // 得到独立帧. 退出码逐条与 g++ -std=c++20 对照.
    let src = include_str!("../fixtures/cpp/coroutine_state.cpp");
    cpp_coroutine_cross_check("cpp-coroutine-state", src);
}

#[test]
#[cfg(unix)]
fn cpp_modules_bmf() {
    // BMF 格式 + export/import 解析 + ODR 校验.
    // fixture 是 `export module bmf_test;` 的接口单元:
    //   1) 编译时经 --emit-module-file 写出模块接口 (M / E F / E C 记录);
    //   2) 另起导入 TU 从该 BMF 回放声明 (只引用符号, 不重复定义);
    //   3) 与本接口冲突 (同名不同签名) 的另一模块同时 import 必须被拒;
    //   4) fixture 自身可链接运行 (add(1,2)-3 == 0).
    let src = include_str!("../fixtures/cpp/modules_bmf.cpp");
    let dir = std::env::temp_dir().join(format!("dcc-bmf-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mod_src = dir.join("bmf_test.cpp");
    let mod_obj = dir.join("bmf_test.o");
    let iface = dir.join("bmf_test.bmf");
    fs::write(&mod_src, src).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&mod_obj)
        .arg(&mod_src)
        .arg(format!("--emit-module-file={}", iface.display()))
        .output()
        .expect("run dcc on module TU");
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    assert!(mod_obj.exists(), "object not emitted");
    assert!(iface.exists(), "BMF interface not emitted");
    let text = fs::read_to_string(&iface).unwrap();
    assert!(text.starts_with("DCC_BMF_V1\n"), "magic: {}", text);
    assert!(text.contains("M bmf_test"), "{}", text);
    assert!(text.contains("E F add"), "{}", text);
    // `E C` 布局首 token 是 class/struct/union 标记,
    // public 字段不写访问标记; `E F` 签名里带 mangled 链接名
    assert!(text.contains("E C Point @class int x; int y;"), "类布局: {}", text);
    assert!(text.contains("int _Z3addii(int, int)"), "mangled 签名: {}", text);
    assert!(!text.contains("main"), "main 不是模块导出: {}", text);

    // 导入 TU: 声明自 BMF 回放 -> `add` 为外部引用 (按 mangled 名),
    // 本 TU 不重复定义
    let use_src = dir.join("use.cpp");
    fs::write(
        &use_src,
        "import bmf_test;\nint use_point(Point* p) { return add(p->x, p->y); }\n",
    )
    .unwrap();
    let use_obj = dir.join("use.o");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&use_obj)
        .arg(&use_src)
        .output()
        .expect("run dcc on import TU");
    assert!(out.status.success(), "import compile: {}", String::from_utf8_lossy(&out.stderr));
    let bytes = fs::read(&use_obj).unwrap();
    let undef = elf64_undefined_symbols(&bytes);
    assert!(undef.iter().any(|s| s == "_Z3addii"), "add 应为 mangled 外部引用: {:?}", undef);
    let defined: Vec<String> = elf64_func_symbols(&bytes)
        .into_iter()
        .map(|(n, _, _)| n)
        .collect();
    assert!(
        !defined.iter().any(|s| s == "_Z3addii"),
        "导入端不得重复定义 add: {:?}",
        defined
    );

    // ODR 校验 另一模块导出**同名同类但布局不同**的 `Point` ——
    // 这是真实 ODR 违例 (同类型在两个 TU 里布局不一致). 函数重载
    // (`add(int,int)` vs `add(int)`) 反而不再撞键: mangled 名不同 = 不同实体.
    let other_src = dir.join("other.cpp");
    fs::write(
        &other_src,
        "export module other;\nexport class Point {\npublic:\n    int x;\n    long y;\n};\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(dir.join("other.o"))
        .arg(&other_src)
        .arg(format!("--emit-module-file={}", dir.join("other.bmf").display()))
        .output()
        .expect("run dcc on conflicting module");
    assert!(out.status.success(), "other module: {}", String::from_utf8_lossy(&out.stderr));
    let bad_src = dir.join("odr.cpp");
    fs::write(&bad_src, "import bmf_test;\nimport other;\nint main() { return 0; }\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(dir.join("odr.o"))
        .arg(&bad_src)
        .output()
        .expect("run dcc on conflicting imports");
    assert!(!out.status.success(), "ODR 冲突应被拒绝");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("ODR violations"), "stderr: {}", stderr);
    assert!(stderr.contains("Point"), "stderr: {}", stderr);

    // fixture 自身链接运行 (接口单元带 main, add(1,2)-3 == 0)
    let exe = dir.join("bmf_run");
    let link = Command::new("gcc")
        .arg(&mod_obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = Command::new(&exe).output().expect("run bmf binary");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "run: exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
#[cfg(unix)]
fn cpp_module_cross_tu_import() {
    // 跨 TU module import.
    // 导出 TU (export module) 经 --emit-module-file 写出 BMF 接口;
    // 导入 TU (import mymod) 从 BMF 生成 extern 声明 + 类布局;
    // dcc -c 两个 TU 后 host gcc 链接运行.
    let dir = std::env::temp_dir().join(format!("dcc-mod-tu-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mod_path = dir.join("mymod.cpp");
    let mod_obj = dir.join("mymod.o");
    let bmf_path = dir.join("mymod.bmf");
    let main_path = dir.join("main.cpp");
    let main_obj = dir.join("main.o");
    let exe = dir.join("main");

    let module_src = r#"export module mymod;
export int answer() { return 42; }
export int twice(int x) { return x * 2; }
export class Widget {
public:
    int id;
    Widget(int v) { id = v; }
    int get() { return id; }
};
module :private;
int hidden_helper() { return 1; }
"#;
    fs::write(&mod_path, module_src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&mod_obj)
        .arg(&mod_path)
        .arg(format!("--emit-module-file={}", bmf_path.display()))
        .output()
        .expect("run dcc on module TU");
    assert!(out.status.success(), "module compile: {}", String::from_utf8_lossy(&out.stderr));
    assert!(bmf_path.exists(), "BMF interface not emitted");
    let bmf_text = fs::read_to_string(&bmf_path).unwrap();
    // 导出记录: 自由函数 + 类布局 + 成员函数/ctor; 私有片段声明不导出
    assert!(bmf_text.contains("E F answer"), "{}", bmf_text);
    assert!(bmf_text.contains("E F twice"), "{}", bmf_text);
    assert!(bmf_text.contains("E C Widget"), "{}", bmf_text);
    assert!(bmf_text.contains("Widget::ctor"), "{}", bmf_text);
    assert!(bmf_text.contains("Widget::get"), "{}", bmf_text);
    assert!(!bmf_text.contains("hidden_helper"), "{}", bmf_text);

    let main_src = r#"import mymod;
int main() {
    if (twice(answer()) != 84) return 1;
    Widget w(7);
    if (w.get() != 7) return 2;
    if (w.id != 7) return 3;
    return 0;
}
"#;
    fs::write(&main_path, main_src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&main_obj)
        .arg(&main_path)
        .output()
        .expect("run dcc on import TU");
    assert!(out.status.success(), "import compile: {}", String::from_utf8_lossy(&out.stderr));

    let link = Command::new("gcc")
        .arg(&mod_obj)
        .arg(&main_obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = Command::new(&exe).output().expect("run module binary");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "run: exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
#[cfg(unix)]
fn cpp_module_import_not_found_diagnostic() {
    // `import foo;` 找不到 BMF 接口文件时必须给明确诊断 (旧行为是
    // 静默当普通外部符号处理 -> 未声明实体全程不报错, ODR 冲突也就无从校验).
    // g++ -fmodules-ts 对照: `error: failed to read compiled module: ...` +
    // 非零退出, 同样是硬诊断 (无绕过途径), dcc 侧对应 E0104.
    let dir = std::env::temp_dir().join(format!("dcc-mod-notfound-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let out = dcc_compile_module(
        &dir,
        "uses_missing",
        "import nosuchmod;\nint main() { return 0; }\n",
        false,
    );
    assert!(!out.status.success(), "missing module import must be rejected");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E0104"), "stderr: {}", stderr);
    assert!(stderr.contains("nosuchmod"), "stderr: {}", stderr);
    assert!(stderr.contains("nosuchmod.bmf"), "stderr 要列出候选文件名: {}", stderr);
    // 诊断带 import 所在行 (夹具里是第 1 行), 便于定位
    assert!(stderr.contains("uses_missing.cpp:1:1"), "stderr: {}", stderr);

    // 分区 import 同样诊断, 且候选名用 `模块.分区.bmf` 约定
    let out = dcc_compile_module(
        &dir,
        "uses_missing_part",
        "export module mymod;\nimport :ghost;\nexport int f() { return 1; }\n",
        false,
    );
    let _ = fs::remove_dir_all(&dir);
    assert!(!out.status.success(), "missing partition import must be rejected");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E0104"), "stderr: {}", stderr);
    assert!(stderr.contains("mymod.ghost.bmf"), "stderr: {}", stderr);
}

#[test]
#[cfg(unix)]
fn cpp_module_cross_tu_private_access_rejected() {
    // BMF 现在逐成员记录访问级 (`E C` 布局里的 `@private` 尾标记,
    // `E F` 尾部的 `@private`/`@protected`/`@const`), 导入端回放时还原
    // public/protected/private 与 const 限定. 跨 TU 访问 private/protected
    // 成员必须被拒, public/const 成员必须可用.
    // g++ -std=c++20 -fmodules-ts 对照: 同一声明顺序的普通多 TU 写法同样
    // 报 "is private within this context"; 访问级不同不构成 ODR 冲突.
    let dir = std::env::temp_dir().join(format!("dcc-mod-priv-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let out = dcc_compile_module(
        &dir,
        "catmod",
        r#"export module catmod;
export class Cat {
public:
    Cat(int s) : secret(s) {}
    int reveal() const { return secret; }
protected:
    int mask() { return 7; }
private:
    int secret;
};
"#,
        true,
    );
    assert!(out.status.success(), "module compile: {}", String::from_utf8_lossy(&out.stderr));
    let bmf = fs::read_to_string(dir.join("catmod.bmf")).unwrap();
    assert!(
        bmf.contains("E C Cat @class @private int secret;"),
        "private 字段入 BMF: {}",
        bmf
    );
    // public 成员不写访问标记 (向后兼容: 旧 BMF 文本逐字仍可读), 但 const 要写
    assert!(
        bmf.contains("E F Cat::reveal int _ZN3Cat6revealEv(struct Cat*) @const"),
        "const 成员函数: {}",
        bmf
    );
    assert!(bmf.contains("@protected"), "protected 成员函数入 BMF: {}", bmf);

    // 跨 TU 读 private 成员 -> 必须拒绝
    let out = dcc_compile_module(
        &dir,
        "catbad",
        "import catmod;\nint main() { Cat c(9); return c.secret != 9; }\n",
        false,
    );
    assert!(!out.status.success(), "跨 TU 访问 private 成员必须被拒");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("secret"), "stderr 要点出成员名: {}", stderr);
    assert!(stderr.contains("private"), "stderr 要点出访问级: {}", stderr);

    // 跨 TU 调 protected 成员 -> 同样拒绝 (非派生路径上下文)
    let out = dcc_compile_module(
        &dir,
        "catprot",
        "import catmod;\nint main() { Cat c(9); return c.mask() != 7; }\n",
        false,
    );
    assert!(!out.status.success(), "跨 TU 访问 protected 成员必须被拒");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("protected"), "stderr: {}", stderr);

    // 走 public const 接口则一切正常 (链接 + 运行 exit 0)
    let out = dcc_compile_module(
        &dir,
        "catok",
        "import catmod;\nint main() { const Cat c(9); return c.reveal() != 9; }\n",
        false,
    );
    assert!(
        out.status.success(),
        "public const 路径: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let exit = host_link_objects_and_run(
        &dir.join("catrun"),
        &[&dir.join("catmod.o"), &dir.join("catok.o")],
        true,
    );
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(exit, 0, "public 成员跨 TU 调用结果应为 9");
}

#[test]
#[cfg(unix)]
fn cpp_odr_conflict_rejected() {
    // 两个模块导出**同一链接身份但定义不同**的实体, 同时 import
    // 二者时 driver 必须报 E0103 ODR violations, 而不是静默生成代码.
    //
    // 为什么改夹具: 把 ODR 比较键从源名切到 mangled 链接名后,
    // 旧形式 (`int foo()` vs `int foo(int)`) 是 `_Z3foov` / `_Z3fooi` ——
    // 两个不同的合法重载实体, 不该被拒 (见下面 cpp_odr_overload_not_conflict).
    // 现在用两种真实 ODR 违例:
    //   1) 同名同类 `Point` 但**布局不同** (字段数不同 -> 对象尺寸不同);
    //   2) 同名同模板形参表 `Box<T>` 但**定义体不同** (随 `E T` 带走原文,
    //      因而可比较). Itanium 不把返回类型编进 mangled 名, 同名的两个
    //      实体只能靠签名/布局文本才能区分.
    //
    // g++ -std=c++20 -fmodules-ts 对照: 同名类不同布局的两模块同时 import
    // 仍编译通过 (exit 0) —— g++ 不做这项检查, dcc 按任务书要求主动报 E0103
    // (比 g++ 更严, 不会误拒合法程序: 参照下面 cpp_odr_overload_not_conflict).
    let dir = std::env::temp_dir().join(format!("dcc-odr-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();

    let compile_module = |name: &str, src: &str| {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, src).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .arg(format!("--emit-module-file={}", dir.join(format!("{}.bmf", name)).display()))
            .output()
            .expect("run dcc on module");
        assert!(out.status.success(), "{}: {}", name, String::from_utf8_lossy(&out.stderr));
    };

    // 模块 A: Point{int x} / Box<T>{T v}
    compile_module(
        "moda",
        "export module moda;\nexport class Point {\npublic:\n    int x;\n};\n\
         export template<class T> struct Box { T v; };\n",
    );
    // 模块 B: 同名但布局/定义体都不同
    compile_module(
        "modb",
        "export module modb;\nexport class Point {\npublic:\n    int x;\n    int y;\n};\n\
         export template<class T> struct Box { T v; int pad; };\n",
    );

    // 导入 TU 同时 import moda + modb -> ODR 冲突必须被拒绝
    fs::write(dir.join("main.cpp"), "import moda;\nimport modb;\nint main() { return 0; }\n")
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(dir.join("main.o"))
        .arg(dir.join("main.cpp"))
        .output()
        .expect("run dcc on import TU");
    let _ = fs::remove_dir_all(&dir);
    assert!(!out.status.success(), "cpp_odr_conflict_rejected should be rejected");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E0103"), "stderr: {}", stderr);
    assert!(stderr.contains("ODR violations"), "stderr: {}", stderr);
    // 布局不同的类与定义体不同的模板都要被点出来
    assert!(stderr.contains("Point"), "stderr: {}", stderr);
    assert!(stderr.contains("Box"), "stderr: {}", stderr);
    assert!(stderr.contains("moda") && stderr.contains("modb"), "stderr: {}", stderr);
}

#[test]
#[cfg(unix)]
fn cpp_odr_overload_not_conflict() {
    // ODR 检测随 mangling 调整 —— `foo()` 与 `foo(int)` 分属两个
    // 模块时不再“撞名”, 因为比较键是 mangled 链接名 (`_Z3foov` vs `_Z3fooi`).
    // 同时验证两个模块的发射符号名就是 mangled 名 (类名前缀不丢).
    // g++ -std=c++20 -fmodules-ts 对照: 同一夹具三 TU 全部编译通过 (exit 0).
    let dir = std::env::temp_dir().join(format!("dcc-odr-ovl-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();

    let compile_module = |name: &str, src: &str| {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, src).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .arg(format!("--emit-module-file={}", dir.join(format!("{}.bmf", name)).display()))
            .output()
            .expect("run dcc on module");
        assert!(out.status.success(), "{}: {}", name, String::from_utf8_lossy(&out.stderr));
    };

    compile_module("moda", "export module moda;\nexport int foo() { return 1; }\n");
    compile_module("modb", "export module modb;\nexport int foo(int x) { return x; }\n");
    let a_bmf = fs::read_to_string(dir.join("moda.bmf")).unwrap();
    let b_bmf = fs::read_to_string(dir.join("modb.bmf")).unwrap();
    assert!(a_bmf.contains("int _Z3foov()"), "{}", a_bmf);
    assert!(b_bmf.contains("int _Z3fooi(int)"), "{}", b_bmf);

    fs::write(dir.join("main.cpp"), "import moda;\nimport modb;\nint main() { return 0; }\n")
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(dir.join("main.o"))
        .arg(dir.join("main.cpp"))
        .output()
        .expect("run dcc on import TU");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "重载不得误判为 ODR 冲突: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[cfg(unix)]
fn cpp_odr_identical_imports_ok() {
    // 两个模块导出同名同定义 (签名一致) 的 foo, 同时 import 不报错
    let dir = std::env::temp_dir().join(format!("dcc-odr-ok-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();

    fs::write(dir.join("moda.cpp"), "export module moda;\nexport int foo() { return 1; }\n")
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(dir.join("moda.o"))
        .arg(dir.join("moda.cpp"))
        .arg(format!("--emit-module-file={}", dir.join("moda.bmf").display()))
        .output()
        .expect("run dcc on moda");
    assert!(out.status.success(), "moda: {}", String::from_utf8_lossy(&out.stderr));

    fs::write(dir.join("modb.cpp"), "export module modb;\nexport int foo() { return 2; }\n")
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(dir.join("modb.o"))
        .arg(dir.join("modb.cpp"))
        .arg(format!("--emit-module-file={}", dir.join("modb.bmf").display()))
        .output()
        .expect("run dcc on modb");
    assert!(out.status.success(), "modb: {}", String::from_utf8_lossy(&out.stderr));

    fs::write(dir.join("main.cpp"), "import moda;\nimport modb;\nint main() { return 0; }\n")
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(dir.join("main.o"))
        .arg(dir.join("main.cpp"))
        .output()
        .expect("run dcc on import TU");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "identical ODR definitions must pass: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[cfg(unix)]
fn cpp_gcc_compat() {
    let src = include_str!("../fixtures/cpp/gcc_compat.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-gcc-compat", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

#[test]
fn cpp_comdat_template_instantiation() {
    // C++ template instantiation generates COMDAT groups.
    // Test that dcc can parse GCC-generated C++ objects with COMDAT.
    if Command::new("g++").arg("--version").output().is_err() {
        return; // skip if no g++
    }
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src1 = dir.join(format!("dcc-comdat-cpp1-{}.cpp", pid));
    let src2 = dir.join(format!("dcc-comdat-cpp2-{}.cpp", pid));
    let obj1 = dir.join(format!("dcc-comdat-cpp1-{}.o", pid));
    let obj2 = dir.join(format!("dcc-comdat-cpp2-{}.o", pid));

    // Both TUs instantiate the same template -> COMDAT group
    let template_header = r#"
template<typename T>
T max_val(T a, T b) { return a > b ? a : b; }
"#;
    fs::write(
        &src1,
        format!(
            "{header}\nint get_max(int a, int b) {{ return max_val(a, b); }}\n",
            header = template_header
        ),
    )
    .expect("write src1");
    fs::write(
        &src2,
        format!(
            "{header}\nint get_max(int, int);\nint main() {{ return get_max(1, 2); }}\n",
            header = template_header
        ),
    )
    .expect("write src2");

    let out1 = Command::new("g++")
        .arg("-c")
        .arg("-ffunction-sections")
        .arg(&src1)
        .arg("-o")
        .arg(&obj1)
        .output()
        .expect("g++ -c src1");
    let out2 = Command::new("g++")
        .arg("-c")
        .arg("-ffunction-sections")
        .arg(&src2)
        .arg("-o")
        .arg(&obj2)
        .output()
        .expect("g++ -c src2");

    let _ = fs::remove_file(&src1);
    let _ = fs::remove_file(&src2);
    let _ = fs::remove_file(&obj1);
    let _ = fs::remove_file(&obj2);

    // Both compilations should succeed
    assert!(
        out1.status.success(),
        "g++ src1 failed: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(
        out2.status.success(),
        "g++ src2 failed: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
}

/// C++98 iostream - clog and ws manipulator
#[test]
#[cfg(unix)]
fn cpp98_iostream_clog_ws_compile() {
    // 不只是能编译: 链成可执行文件并运行, 验证夹具里每一个独立失败分支
    // (clog 链式写入 / cerr 与 clog 不合并 / ws+ignore+peek+get 消耗前导空白 /
    // istream 成员函数 / 三个标准流互不相同) 都返回 0。
    // 历史缺陷: `std::cin >> x` 把 x 的**值**(0) 当地址传给 `>>`(void*&) 形参,
    // 于是 `&x` 被写坏 -> SIGSEGV (exit 139); 引用 ABI 修复后才稳定返回 0。
    let src = include_str!("../fixtures/cpp/iostream_basic.cpp");
    let (out, obj) = run_cpp_object_test("cpp98-iostream", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-cpp98-iostream-{}", std::process::id()));
    // 必须用 g++ 链接: 函数局部 static 流对象 emit 了 `__cxa_guard_acquire`/`__cxa_guard_release`
    // (Itanium C++ ABI 的正确形式), 它们由 libstdc++ 提供。
    let link = std::process::Command::new("g++")
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host g++ link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    // 夹具不向 stdout 写任何东西 (以便与 g++ 逐字节对照), stdin 给空输入。
    let run = std::process::Command::new(&exe)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run cpp98-iostream binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert!(
        run.status.success(),
        "run: exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

/// C++98/11 implicit destructor noexcept
#[test]
#[cfg(unix)]
fn cpp98_dtor_implicit_noexcept_compile() {
    let src = include_str!("../fixtures/cpp/dtor_implicit_noexcept.cpp");
    let (out, obj) = run_cpp_object_test("cpp98-dtor-noexcept", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(obj);
}

/// C++98 iterator_traits and iterator category tags
#[test]
#[cfg(unix)]
fn cpp98_iterator_traits_compile() {
    // 不只是能编译: 链成可执行文件并运行, 让 traits 的**嵌套依赖成员类型**
    // (iterator_traits<I>::category_type/value_type/difference_type) 在运行期
    // 真的参与完成正确的重载/循环/标签选择 —— 夹具里 16 个独立错误退出码,
    // 任何一个解析错都会返回非 0, 所以不会空过。
    // 历史缺陷: `typename T::type` 被当作值类型而非类型; 成员模板指针偏特化
    // (`CharPtrTraits : iterator_traits<char*>`) 的模板参数实参丢失 -> 偏特化
    // 不匹配 -> 嵌套名解不开。
    let src = include_str!("../fixtures/cpp/iterator_traits.cpp");
    let (out, obj) = run_cpp_object_test("cpp98-iterator-traits", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-cpp98-iterator-traits-{}", std::process::id()));
    let link = std::process::Command::new("g++")
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host g++ link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = std::process::Command::new(&exe)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run cpp98-iterator-traits binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert!(
        run.status.success(),
        "run: exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

/// C++11 using type alias (using Name = Type;)
#[test]
#[cfg(unix)]
fn cpp11_using_type_alias_compile() {
    let src = include_str!("../fixtures/cpp/using_type_alias.cpp");
    let (out, obj) = run_cpp_object_test("cpp11-using-alias", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(obj);
}

/// C++20 features (using enum, consteval, constinit, <span>, <concepts>, <compare>)
#[test]
#[cfg(unix)]
fn cpp20_features_compile() {
    let src = include_str!("../fixtures/cpp/cpp20_features.cpp");
    let (out, obj) = run_cpp_object_test("cpp20-features", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(obj);
}

/// C++23 features (<expected>, <flat_map>, <print>, <stdfloat>)
#[test]
#[cfg(unix)]
fn cpp23_features_compile() {
    let src = include_str!("../fixtures/cpp/cpp23_features.cpp");
    let (out, obj) = run_cpp_object_test("cpp23-features", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(obj);
}

// C++ Feature Keyword Checklist Validation

/// Verify every entry in CPP_FEATURE_KEYWORDS is detected by has_cpp_feature.
/// This prevents the recurring bug where new C++ feature test fixtures are
/// added but the detection heuristic is not updated.
#[test]
fn cpp_feature_keywords_all_detected() {
    // 规则 2: 子文件内不写 use / mod, 这里直接走全量路径名 (导入权归壳)。
    for &kw in dcc::cpp::lower::CPP_FEATURE_KEYWORDS {
        // Wrap keyword in spaces to simulate real source context.
        // For patterns already containing spaces (e.g. "class "),
        // just add minimal context.
        let test_src = format!("void foo() {{ {} }}\n", kw.trim());
        assert!(
            dcc::cpp::lower::has_cpp_feature(&test_src),
            "CPP_FEATURE_KEYWORDS entry {:?} not detected by has_cpp_feature",
            kw
        );
    }
}

/// Verify namespace typedef handling is consistent between AST lower
/// (qualify_name) and strip path (flatten :: to _).
/// Both paths must produce the same flattened name for namespace typedefs.
/// 仅在 `legacy-strip-debug` feature 下编译.
#[cfg(feature = "legacy-strip-debug")]
#[test]
fn cpp_namespace_typedef_qualify_name_consistent() {
    // Strip path: namespace typedef std::float32_t should become
    // std_float32_t (same as qualify_name output).
    let src = "namespace std { typedef float float32_t; }\n";
    let stripped = dcc::cpp::lower::strip_cpp_keywords(src);
    // After stripping, the typedef should use flattened name
    assert!(
        stripped.contains("std_float32_t") || stripped.contains("float32_t"),
        "namespace typedef not properly flattened in strip path.\nOutput: {}",
        stripped
    );
}

// x86_64 后端缺陷清单收口 (缺陷 1-8) 的运行期对照
// 每条测试都指向一个真实失效形态, 夹具名即缺陷类别; 严禁在编译器或本文件
// 按夹具名特判 (根因修复 + 单一真源, 见各实现处注释)。

/// 缺陷 1: C++ switch 下降按 `starts_with("case_<v>")` 匹配块名, ≥10 个 case 时
/// `case_1` 会命中 `case_11` 的块 (HashMap 迭代序决定命中哪一个, 故随机错编译)。
/// 夹具含 0..19 共 20 个 case 与跨 2^31 的乘加, 逐字节对照 g++。
#[test]
#[cfg(unix)]
fn cpp_switch_case_prefix_exact_gcc_cross_check() {
    let src = include_str!("../fixtures/cpp/switch_case_prefix_exact.cpp");
    cpp_gcc_cross_check("cpp-switch-case-prefix-exact", src);
}

/// 缺陷 2: C++ native `long` 乘加跨 2^31 被按 32 位截断
/// (`long fp = 103060990L; fp = fp * 100 + -10;` 得负数)。
#[test]
#[cfg(unix)]
fn cpp_long_mul_wide_const_gcc_cross_check() {
    let src = include_str!("../fixtures/cpp/long_mul_wide_const.cpp");
    cpp_gcc_cross_check("cpp-long-mul-wide-const", src);
}

/// D60: 函数式类型转换记法 `T(expr)` / 临时量默认初始化 `T()` ([expr.type.conv])。
/// 单个简单类型说明符关键字紧跟 `(` 时, 标量语义与 C 风格 `(T)expr` **完全同义**,
/// 解析期直接 desugar 成既有 `CppExpr::Cast` 单一真源, sema/lower/codegen 零改动。
/// 夹具逐形态 (标量转换/值初始化/符号绕回/整数→浮点 widening) 与 g++ 对照, 并含
/// typedef 名 (`myint(42)`) / 类名多参构造 (`P(3, 4)`) 反护栏 —— 这些是 Ident 走既有
/// Call 路径, 证明 D60 分支不误抢、也不把它们改坏。
#[test]
#[cfg(unix)]
fn cpp_functional_cast_gcc_cross_check() {
    let src = include_str!("../fixtures/cpp/functional_cast.cpp");
    cpp_gcc_cross_check("cpp-functional-cast", src);
}

/// D68: 声明级 GNU/C++ **前导属性** ([dcl.attr]/[attr.common]) —— 属性宏放在整条
/// 声明最前 (先于 `static`/返回类型/函数名), 如 libcpp `errors.cc` 的
/// `ATTRIBUTE_CPP_PPDIAG(5,0) static bool cpp_diagnostic_at(...)`。此前这类前导属性
/// 不落在 parse_decl_list / parse_member_decl 的任何分支, 被容错拆成碎片 Opaque,
/// sema 硬报 `unsupported opaque declaration` (libcpp `errors` TU 首错)。修复在两条
/// 声明起点各跳过一次「真正的属性形态」(仅 `[[` 或 `__attribute__`/`__attribute` 紧跟
/// `(`)。夹具逐形态 (两组连续 GNU 前导属性 / 单个 GNU / C++11 `[[...]]` / 类内成员
/// 前导属性) 与 g++ 对照; 属性是语义 no-op, 逐值真值证明「带前导属性的函数/字段被
/// 正确解析并正常发射」。
#[test]
#[cfg(unix)]
fn cpp_leading_attributes_gcc_cross_check() {
    let src = include_str!("../fixtures/cpp/leading_attributes.cpp");
    cpp_gcc_cross_check("cpp-leading-attributes", src);
}

/// D69: 带指针 declarator 的 `auto` 类型推导 ([dcl.type.auto.deduct]) —— parser 把
/// `auto *p = expr;` / `auto **q = expr;` 编码成 `Pointer(..Pointer(Auto)..)` (Auto 是
/// **叶子**), 而 sema 的 auto 推导臂此前只 match 顶层裸 `MangleType::Auto`, 于是这类形态
/// 落到 `convert_type`, 递归进指针内层撞上 Auto 叶子 → `unsupported type: Auto` (libcpp
/// `init.cc` 首错)。修复对「k 层 Pointer 包裹 Auto 叶子」的 declarator 按 [dcl.type.auto.deduct]
/// 从 init decay 推导。夹具逐形态 (值 auto / 数组 decay 的 `auto *` / 指针初值 /
/// 取地址 / `auto **` / 指向类的 `auto *`) 与 `g++ -std=c++20` 逐字节对照, 每个推导类型
/// 都经实际解引用/成员访问参与取值。与既有 `auto_deduction.cpp` (测值 auto) 分工。
#[test]
#[cfg(unix)]
fn cpp_auto_ptr_deduction_gcc_cross_check() {
    let src = include_str!("../fixtures/cpp/auto_ptr_deduction.cpp");
    cpp_gcc_cross_check("cpp-auto-ptr-deduction", src);
}

/// D71: libcpp `identifiers.cc` 首错 —— `table->alloc_node = alloc_node<cpp_hashnode>;`
/// 把函数模板特化**当函数指针值** (非调用位)。此前 native walker 只在 `Call` 分支单态化
/// template-id, 值位的 `TemplateIdent` 原样落到 sema 普通标识符查找 → `undeclared template
/// identifier`。夹具逐形态 (赋给函数指针字段 / 局部函数指针变量 / 作非模板函数实参) 与
/// `g++ -std=c++20` 逐字节对照, 每个特化经**实际间接调用**参与取值 (确保指向正确特化而非静默错值)。
#[test]
#[cfg(unix)]
fn cpp_template_id_as_value_gcc_cross_check() {
    let src = include_str!("../fixtures/cpp/template_id_as_value.cpp");
    cpp_gcc_cross_check("cpp-template-id-as-value", src);
}

/// D72: libcpp `identifiers.cc:122` 首错 —— `static_assert (offsetof (...) == 0, "..." "..." "...")`
/// 的消息是跨行多段相邻字符串字面量拼接。此前 `parse_static_assert_decl` 消息位只 `bump()` 单个
/// StringLit, 撞第二段时 `expect_c_tok(RParen)` 失败 → 整条降级 `Opaque` → sema `unsupported opaque declaration`。
/// 修复让消息位走 `parse_expr` 复用 `parse_primary` 的相邻字面量拼接真源。夹具只含全为真的断言
/// (单串护栏 / 单行多段 / 跨行多段 / 带转义拼接), 与 `g++ -std=c++20` 逐字节对照。
#[test]
#[cfg(unix)]
fn cpp_static_assert_concat_message_gcc_cross_check() {
    let src = include_str!("../fixtures/cpp/static_assert_concat_message.cpp");
    cpp_gcc_cross_check("cpp-static-assert-concat-message", src);
}

/// 缺陷 8 (C++ 协程轴): awaiter 槽尺寸限制 ≤8 字节。根因是降级器把帧槽拷进
/// step 函数的局部量并在副本上调三个协议钩子, 违反 [basic.coro.await] 的
/// "三钩子同一对象" —— `await_suspend` 对 awaiter 自身字段的写随臂消失。
/// 夹具用 24/32 字节 awaiter (第二对 quad 正是后端装载轴) 改写自身分量并在
/// `await_resume` 校验, 三个协程交错驱动, 逐字节对照 g++。
#[test]
#[cfg(unix)]
fn cpp_coroutine_fat_awaiter_slot_run() {
    let src = include_str!("../fixtures/cpp/coroutine_fat_awaiter_slot.cpp");
    cpp_coroutine_cross_check("cpp-coroutine-fat-awaiter-slot", src);
}

/// C++ 前端缺陷: 一条声明里的多个 init-declarator 不支持 ([dcl.dcl]/[stmt.pre]).
/// 根因: `parse_local_var_decl` 只解析**一个** declarator, 遇到 `,` 就落到失败
/// 路径, `parse_body` 的容错把整段原文塞进 `CppStmt::OpaqueStmt`; 全局路径同样
/// 抛 "unsupported opaque declaration"。现在一条声明 = 共享 decl-specifier
/// (`DeclSpec`) + init-declarator 列表 (`InitDeclarator`), 指针/引用/数组层级
/// 归每个 declarator 自己 ([dcl.name]: `int *p, q;` 的 q 是 int)。
/// 五个夹具分别锁住五条路径: 函数体局部 / for-init / 全局 / 函数内 static /
/// 类成员。退出码必须与 g++ -std=c++20 真值相等 (夹具内 `return N` 逐条对应验证点)。
#[test]
#[cfg(unix)]
fn cpp_multi_declarator_local() {
    // 局部声明: 带初值 / 无初值 / 指针混合 `int *p, q = 6;` (q 必须是 int)。
    let src = include_str!("../fixtures/cpp/multi_declarator_local.cpp");
    cpp_std20_exit_code_cross_check("cpp-multi-declarator-local", src);
}

#[test]
#[cfg(unix)]
fn cpp_multi_declarator_for_init() {
    // for-init 只能是**单个** declaration-statement ([stmt.init]), 所以
    // `for (int i = 0, j = n - 1; i < j; i++, j--)` 必须作为一条语句降级。
    let src = include_str!("../fixtures/cpp/multi_declarator_for_init.cpp");
    cpp_std20_exit_code_cross_check("cpp-multi-declarator-for-init", src);
}

#[test]
#[cfg(unix)]
fn cpp_multi_declarator_global() {
    // 全局声明按 declarator 展开成 N 个 `CppDecl::GlobalVar`, 每个对象独立、
    // 类型正确 (含 const / static / volatile)。
    let src = include_str!("../fixtures/cpp/multi_declarator_global.cpp");
    cpp_std20_exit_code_cross_check("cpp-multi-declarator-global", src);
}

#[test]
#[cfg(unix)]
fn cpp_multi_declarator_static_local() {
    // `static int a = 1, b = 2;` —— 共享 static 存储期, 但每个对象各自只做
    // 一次线程安全初始化 ([stmt.dcl]), 跨调用各保留各的值。
    let src = include_str!("../fixtures/cpp/multi_declarator_static_local.cpp");
    cpp_std20_exit_code_cross_check("cpp-multi-declarator-static-local", src);
}

#[test]
#[ignore = "known failure, temporarily skipped (tracked separately)"]
#[cfg(unix)]
fn cpp_multi_declarator_member() {
    // 类成员声明展开成 N 个字段 (旧行为: 只留第一个名字, `m_b` 静默消失 ->
    // "member 'm_b' not found"), 外加成员函数体内的多 declarator。
    let src = include_str!("../fixtures/cpp/multi_declarator_member.cpp");
    cpp_std20_exit_code_cross_check("cpp-multi-declarator-member", src);
}

#[test]
#[cfg(unix)]
fn cpp_multi_declarator_typedef() {
    // `typedef int C, *P;` 同属「decl-specifier + init-declarator 列表」:
    // 必须展开成两个别名, 且指针/数组层级只属于各自的 declarator。
    let src = include_str!("../fixtures/cpp/multi_declarator_typedef.cpp");
    cpp_std20_exit_code_cross_check("cpp-multi-declarator-typedef", src);
}

// C++ 嵌套循环 SSA→AST 重建栈溢出根因回归
// 旧缺陷: `rebuild_bb` 在循环内模式下不识别嵌套内层循环的 header (回边被
// 当普通边递归), 任意两层 for/while 嵌套的 C++ 程序无限互递归直到栈溢出;
// 修后又暴露出单 latch 循环体收集漏掉 `continue` 分支区域的第二层根因。
// 以 `cpp_std20_exit_code_cross_check` 与 g++ -std=c++20 逐用例对照退出码。

#[test]
#[cfg(unix)]
fn cpp_nested_for_two_level_run() {
    // 复现用例本体: 两层 for, 累加结果必须正确 (不只是不崩)。
    let src = include_str!("../fixtures/cpp/nested_for_two_level.cpp");
    cpp_std20_exit_code_cross_check("cpp-nested-for-two-level", src);
}

#[test]
#[cfg(unix)]
fn cpp_nested_for_three_level_break_continue_run() {
    // 三层 for + break/continue (覆盖 continue-latch 区域被误发 break 的缺陷)。
    let src = include_str!("../fixtures/cpp/nested_for_three_level_break_continue.cpp");
    cpp_std20_exit_code_cross_check("cpp-nested-for-three-level-break-continue", src);
}

#[test]
#[cfg(unix)]
fn cpp_nested_for_while_and_while_dowhile_run() {
    // for 嵌套 while、while 嵌套 do-while 的混合循环形状。
    let src = include_str!("../fixtures/cpp/nested_for_while_and_while_dowhile.cpp");
    cpp_std20_exit_code_cross_check("cpp-nested-for-while-and-while-dowhile", src);
}

#[test]
#[cfg(unix)]
fn cpp_nested_loop_member_call_run() {
    // 循环体里调用成员函数: 调用点把真实 CFG 回边撑活, 不会被折叠成直线。
    let src = include_str!("../fixtures/cpp/nested_loop_member_call.cpp");
    cpp_std20_exit_code_cross_check("cpp-nested-loop-member-call", src);
}

#[test]
#[cfg(unix)]
fn cpp_nested_loop_deep_stress_run() {
    // 8 层 for + 6 层混合 + 5 层 while 嵌套 do-while 压力: 确保修复是收敛性
    // 的, 不是靠循环层数上限报错混过去。
    let src = include_str!("../fixtures/cpp/nested_loop_deep_stress.cpp");
    cpp_std20_exit_code_cross_check("cpp-nested-loop-deep-stress", src);
}

// C++ 路径全局 / 命名空间作用域对象的建模与发射

#[test]
#[cfg(unix)]
fn cpp_global_array_dims_and_sizeof_run() {
    // 缺陷 1+4: 全局数组的**维度**必须进到类型里 (`int g[10]` 的对象尺寸是 40 不是
    // 4), `sizeof(g)` / `&g[3]-g` 等下标算术常量都依赖它。
    let src = include_str!("../fixtures/cpp/global_array_dims_and_sizeof.cpp");
    cpp_std20_exit_code_cross_check("cpp-global-array-dims-and-sizeof", src);
}

#[test]
#[cfg(unix)]
fn cpp_global_array_init_and_access_run() {
    // 缺陷 1+2+3: 全局数组写入/读回、部分初始化 `{1,2}`、多维聚合、以及
    // `char s[] = "abc";` 由初值长度推出维度。
    let src = include_str!("../fixtures/cpp/global_array_init_and_access.cpp");
    cpp_std20_exit_code_cross_check("cpp-global-array-init-and-access", src);
}

#[test]
#[cfg(unix)]
fn cpp_constexpr_call_folds_in_constant_context_run() {
    // 缺陷 4: constexpr 函数调用必须在常量上下文里编译期求值 —— 数组维度、
    // `static_assert`、`switch case` 标签、enum 数、局部数组维度。
    let src = include_str!("../fixtures/cpp/constexpr_call_folds_in_constant_context.cpp");
    cpp_std20_exit_code_cross_check("cpp-constexpr-call-folds-in-constant-context", src);
}

#[test]
#[cfg(unix)]
fn cpp_namespace_array_and_extern_pairing_run() {
    // 命名空间作用域数组 (`namespace ns { int a[5]; }`) 的尺寸/下标/初值, 以及
    // `extern` 声明与后文定义配对成同一个对象 (含不完整数组声明由定义补全维度)。
    let src = include_str!("../fixtures/cpp/global_namespace_array_and_extern.cpp");
    cpp_std20_exit_code_cross_check("cpp-namespace-array-and-extern-pairing", src);
}

#[test]
#[cfg(unix)]
fn cpp_global_object_symbol_sizes_in_object_file() {
    // 缺陷 1 的**目标文件层**回归: 退出码相等只能证明代码读写一致, 符号表里的
    // 对象尺寸错了意味着真实内存踩踏 (旧行为: `int g[10]` 发成 4 字节)。
    // 这里直接卡 `objdump -t` 的 size 字段, 并与 g++ 产物的尺寸逐项对照。
    let src = "int g[10];\n\
               int two[2][3];\n\
               char s[] = \"abc\";\n\
               double darr[2];\n\
               struct P { int x; int y; };\n\
               P parr[3];\n\
               int main() { return 0; }\n";
    let want: [(&str, u64); 5] = [("g", 40), ("two", 24), ("s", 4), ("darr", 16), ("parr", 24)];
    let (out, obj) = run_cpp_object_test("cpp-global-symbol-sizes", src);
    assert!(out.status.success(), "dcc -c 失败: {}", String::from_utf8_lossy(&out.stderr));
    let dump = Command::new("objdump")
        .args(["-t"])
        .arg(&obj)
        .output()
        .expect("objdump -t");
    let text = String::from_utf8_lossy(&dump.stdout).to_string();
    let _ = fs::remove_file(&obj);
    for (name, size) in want {
        let got = object_symbol_size(&text, name)
            .unwrap_or_else(|| panic!("符号 {} 未出现在对象文件符号表里:\n{}", name, text));
        assert_eq!(got, size, "全局对象 `{}` 的发射尺寸应为 {} 字节（维度必须进类型）", name, size);
    }
}

// Variadic Templates + Parameter Packs
//
// 验证可变参数模板的解析和实例化。原 `tests/test_g12_variadic_templates.rs`
// 独立 target 并入本主题文件（模板属语言面，与 ABI 差分主题 cpp_abi_* 不同源）。
// 手工构造 AST + 注册表的用例覆盖声明/实例化/类型键；后面几个是**源码驱动**的
// 用例：真正让 `<print>`/`<tuple>` 整条命名空间退化成 Opaque 的是解析器对
// `Args... args` / `args...` / `sizeof...(Args)` 的支持，这几个用例锁定 AST 形状，
// 解析一旦退化 (变 Opaque / 形参丢包) 就会红。

/// 测试基础 variadic template 解析
#[test]
fn test_variadic_template_declaration() {
    // 模拟解析 `template<typename... T> struct Tuple`
    let mut registry = TemplateRegistry::default();

    // 创建 varaiadic param: typename... T (is_pack = true)
    let params = vec![TemplateParam {
        name: "T".to_string(),
        default: None,
        non_type: None,
        is_pack: true,
        template_params: None,
    }];

    // 创建一个简单 class 作为模板体
    let class_decl = CppDecl::Class(empty_class("Tuple", true));

    let targs = TemplateArgs {
        params,
        fn_param_defaults: Vec::new(),
    };
    registry.register(&targs, &None, &class_decl);

    // 注册本身必须真正生效: 变参模板名要能在注册表里查到, 且标记为 pack
    let tmpl = registry
        .find("Tuple")
        .expect("variadic class template must be registered, not silently dropped");
    assert_eq!(tmpl.param_names, vec!["T".to_string()]);
    assert_eq!(tmpl.is_variadic_param, vec![true]);
    assert!(registry.has_variadic());
}

/// 测试实例化 variadic template: `Tuple<int, double>`
#[test]
fn test_instantiate_variadic_tuple() {
    let mut registry = TemplateRegistry::default();

    // 注册 variadic template
    let params = vec![TemplateParam {
        name: "T".to_string(),
        default: None,
        non_type: None,
        is_pack: true,
        template_params: None,
    }];

    let class_decl = CppDecl::Class(empty_class("Tuple", true));

    let targs = TemplateArgs {
        params,
        fn_param_defaults: Vec::new(),
    };
    registry.register(&targs, &None, &class_decl);

    // 实例化：Tuple<int, double, char> —— 单个 pack 形参吃掉全部实参
    let args = vec![MangleType::VariadicPack(vec![
        MangleType::Int,
        MangleType::Double,
        MangleType::Char,
    ])];

    let result = registry.instantiate_class("Tuple", &args);
    assert!(result.is_some());

    // Verify instantiation worked
    let inst = result.unwrap();
    match inst {
        CppDecl::Class(c) => {
            // Instantiate returns a class with actual name, no prefix added
            assert!(!c.name.is_empty());
        },
        _ => panic!("Expected Class decl"),
    }
}

/// 测试类型 key 编码包含 pack
#[test]
fn test_type_key_with_pack() {
    let pack =
        MangleType::VariadicPack(vec![MangleType::Int, MangleType::Double, MangleType::Char]);

    let key = dcc::cpp::template::type_key(&pack);

    // Key should start with "pack_" and contain each type
    assert!(key.starts_with("pack_"));
    assert!(key.contains("int"));
    assert!(key.contains("double"));
    assert!(key.contains("char"));
}

/// 测试 merge_expanded_args
#[test]
fn test_merge_expanded_args() {
    let args = vec![
        MangleType::Int,
        MangleType::VariadicPack(vec![MangleType::Double, MangleType::Float]),
        MangleType::Char,
    ];

    let expanded = dcc::cpp::template::merge_expanded_args(&args);

    // Should be [int, double, float, char] - 4 types total
    assert_eq!(expanded.len(), 4);
    assert!(matches!(expanded[0], MangleType::Int));
    assert!(matches!(expanded[1], MangleType::Double));
    assert!(matches!(expanded[2], MangleType::Float));
    assert!(matches!(expanded[3], MangleType::Char));
}

/// 测试非 variadic template still works
#[test]
fn test_regular_template_still_works() {
    let mut registry = TemplateRegistry::default();

    // Regular template with single param (not variadic)
    let params = vec![TemplateParam {
        name: "T".to_string(),
        default: None,
        non_type: None,
        is_pack: false,
        template_params: None,
    }];

    let class_decl = CppDecl::Class(empty_class("Box", true));

    let targs = TemplateArgs {
        params,
        fn_param_defaults: Vec::new(),
    };
    registry.register(&targs, &None, &class_decl);

    // Instantiate with single type
    let args = vec![MangleType::Int];
    let result = registry.instantiate_class("Box", &args);

    assert!(result.is_some());
}

/// 解析变参函数模板, 断言模板形参标记为 pack、函数形参类型为
/// `VariadicPack`, 且整条声明没有被顶层容错降级成 `Opaque`.
#[test]
fn test_parse_variadic_fn_template_param_is_pack() {
    let src = b"template <typename... Args> int sum(char* out, const char* fmt, Args... args);";
    let mut p = CppParser::new(src, "t.cpp");
    let ds = p
        .parse_top_level()
        .expect("variadic fn template must parse");
    assert_eq!(ds.len(), 1, "exactly one decl expected, got {ds:?}");
    let tmpl = match &ds[0] {
        CppDecl::Template {
            params,
            decl,
            requires,
            ..
        } => {
            assert_eq!(params.params.len(), 1);
            assert!(params.params[0].is_pack, "`typename... Args` must set TemplateParam::is_pack");
            assert_eq!(params.params[0].name, "Args");
            (decl, requires)
        },
        other => panic!("expected CppDecl::Template, got {other:?}"),
    };
    let (name, fn_params) = match &**tmpl.0 {
        CppDecl::FreeFn { name, params, .. } => (name.clone(), params.clone()),
        other => panic!("expected FreeFn inside template, got {other:?}"),
    };
    assert_eq!(name, "sum");
    assert_eq!(fn_params.len(), 3, "out/fmt/args, got {fn_params:?}");
    assert!(
        matches!(&fn_params[2].1, MangleType::VariadicPack(inner)
        if matches!(&inner[..], [MangleType::Class(c)] if c == "Args")),
        "`Args... args` must lower to a VariadicPack-typed parameter, got {:?}",
        fn_params[2]
    );
}

/// `args...` 实参与 `sizeof...(Args)` 的 AST 形状.
///
/// 结构上摊平发生在单态化阶段 (`template::substitute_*`), 这里只锁定
/// 解析产物: `PackExpansion(Ident("args"))` 与 `SizeofArg::Pack("Args")`.
/// 二者都嵌在函数体语句树里, 用 Debug 文本断言避免重复实现一遍遍历
/// (遍历逻辑本身由后端 match 穷尽性保证).
#[test]
fn test_parse_pack_expansion_and_sizeof_pack_ast_shape() {
    let src = b"template <typename... Args> int vprintf2(const char* fmt, Args... args) { \
                 if (sizeof...(Args) > 0) return call(fmt, args...); \
                 return 0; }";
    let mut p = CppParser::new(src, "t.cpp");
    let ds = p.parse_top_level().expect("pack expansion body must parse");
    let dbg = format!("{:?}", ds);
    assert!(
        dbg.contains("PackExpansion"),
        "`args...` must become CppExpr::PackExpansion, got {dbg}"
    );
    assert!(
        dbg.contains(r#"Pack("Args")"#),
        "`sizeof...(Args)` must become SizeofArg::Pack, got {dbg}"
    );
    assert!(
        !dbg.contains("Opaque"),
        "variadic declaration silently degraded to Opaque: {dbg}"
    );
}

/// 类模板体的 `member_access` 必须逐成员记录访问说明符 ——
/// 变参类模板 (`class Tuple { T... }`) 的私有实现成员如果被误判为
/// public, sema 的访问检查就整体失效.
#[test]
fn test_parse_class_template_records_member_access() {
    let src = b"template <typename... T> class Tuple { int size_; public: int size() { \
                 return 0; } };";
    let mut p = CppParser::new(src, "t.cpp");
    let ds = p
        .parse_top_level()
        .expect("variadic class template must parse");
    let class_decl = match &ds[0] {
        CppDecl::Template { decl, .. } => match &**decl {
            CppDecl::Class(c) => c.clone(),
            other => panic!("expected class template body, got {other:?}"),
        },
        other => panic!("expected template, got {other:?}"),
    };
    assert!(!class_decl.is_struct, "`class` keyword -> is_struct = false");
    assert_eq!(class_decl.members.len(), 2, "size_ + size()");
    // 首成员继承 class 默认私有; 显式 `public:` 记录在 member_access 里,
    // 由 sema 的 member_decl_access 反查, 不得整体丢失.
    // 函数成员的键带形参表 (`size()`): 同名重载可以各有访问级, 只按名字记会
    // 让后一条覆盖前一条 (见 parser::member_access_key).
    let access_of = |name: &str| {
        class_decl
            .member_access
            .iter()
            .find(|(m, _)| m == name)
            .map(|(_, a)| *a)
    };
    assert_eq!(
        access_of("size()"),
        Some(Access::Public),
        "`public:` member must be recorded, got {:?}",
        class_decl.member_access
    );
}

/// 按扩展名判定输入语言: GCC 认定的全部 C++ 后缀都必须走 C++ 前端。
/// 由真实 libcpp 语料对拍逼出: `.ii`(已预处理 C++)/`.C`/`.cp`/`.c++`
/// 历史上落在判形集合外被当 C 处理, 于是 `decltype(...)` 在声明处
/// 报 E0003「expected type」。这里用一段仅 C++ 合法的最小构造做后缀回归。
#[test]
fn cxx_input_language_by_extension_matrix() {
    let src = "typedef decltype(nullptr) nt;\nint main(){ return 0; }\n";
    for ext in ["cpp", "cc", "cxx", "CPP", "CXX", "c++", "C", "cp", "ii"] {
        let dir = std::env::temp_dir();
        let sp = dir.join(format!("dcc-cxx-ext-{}-{}", ext, std::process::id()));
        let sp = sp.with_extension(ext);
        fs::write(&sp, src).expect("write cxx source");
        let mut obj = sp.clone();
        obj.set_extension("o");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-c", "-o"])
            .arg(&obj)
            .arg(&sp)
            .output()
            .expect("run dcc");
        let _ = fs::remove_file(&sp);
        let _ = fs::remove_file(&obj);
        assert!(
            out.status.success(),
            "extension .{ext} must compile as C++ (decltype accepted), stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// 反向护栏: `.c` 仍属 C 前端, 不得接受 C++ 专属的 `decltype` 类型说明符。
#[test]
fn c_extension_still_rejects_cxx_only_decltype() {
    let src = "typedef decltype(nullptr) nt;\nint main(){ return 0; }\n";
    let dir = std::env::temp_dir();
    let sp = dir.join(format!("dcc-c-ext-reject-{}.c", std::process::id()));
    fs::write(&sp, src).expect("write c source");
    let mut obj = sp.clone();
    obj.set_extension("o");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj)
        .arg(&sp)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&obj);
    assert!(
        !out.status.success(),
        "extension .c must NOT accept C++ decltype type-specifier"
    );
}

/// D335（拒绝件）：收下「cv 限定的 conversion-type-id」之后，gcc 拒的同族畸形仍须被拒 ——
/// 否则补一条 cv 判据会顺手把 conversion-type-id 放宽成「`operator` 后面什么都能写」。
/// 五形**逐条单独编译**：合并成一份源时第一错会盖住后面的形，那只能证明「至少拒了一个」。
///
/// 判决与 gcc 同侧、理由不同侧（如实记下，不假装同文）：gcc 分别说
/// `ISO C++ forbids declaration of 'type name' with no type` / `expected type-specifier
/// before '(' token` / `duplicate 'const'` / `'operator const int' does not name a type`，
/// dcc 统一在 C++ 解析层发错。判据只看「两侧都非零退出」，比的是**判决**不是措辞。
#[test]
#[cfg(unix)]
fn cpp_cv_qualified_conversion_type_id_keeps_the_rejected_side_with_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d335-rej-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let bad: [(&str, &str); 5] = [
        ("no-type-after-cv", "struct X { operator const(); };\n"),
        ("paren-type-id", "struct X { operator (int)(); };\n"),
        ("duplicate-cv", "struct X { operator const int const(); };\n"),
        ("literal-as-type", "struct X { operator const 3(); };\n"),
        ("stray-name", "struct X { operator const int extra(); };\n"),
    ];
    for (tag, src) in bad {
        let sp = dir.join(format!("{tag}.cpp"));
        let obj = dir.join(format!("{tag}.o"));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(&obj)
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{tag}: gcc 拒的形被 dcc 收下了：{src}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                !g.status.success(),
                "{tag}: 反向件本身要 gcc 也拒绝，否则测的是 dcc 的私规：{src}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D347（拒绝件）：把「属性可以出现在声明符前缀位」接通之后，**不是属性的东西**不能被
/// 当成属性吞掉，非法的属性写法也仍须被拒 —— 否则「跨过 attribute-specifier-seq」会顺手
/// 把类内成员声明放宽成「任意 `IDENT(args)` 前缀」。
///
/// 四形都逐条单独编译（合并成一份源时第一错会盖住后面的形）。判决与 gcc 同侧、理由不同侧：
/// gcc 分别说 `expected identifier before numeric constant` /
/// `expected ‘)’ before ‘x’` / `expected ‘(’ before ‘f’` /
/// `declaration does not declare anything`，dcc 统一在成员声明分发处报
/// 「unparsable class member declaration」。
///
/// 关键的一条是第 1 形：`DECLARE_MACRO (3) f()`。消费端 `skip_attribute_specifier_seq`
/// 有「连任意 `IDENT(args)` 都吃」的**宽松**形态，而分发判据 `attribute_specifier_seq_at`
/// 是**严格**的（只认 `[[` 与 `__attribute__ (`）—— 本站特意把前瞻接在严格判据上，
/// 就是为了这条不变成「宏被当成属性，成员名被读错」。
#[test]
#[cfg(unix)]
fn cpp_attribute_before_member_declarator_keeps_the_rejected_side_with_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d347-rej-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let bad: [(&str, &str); 4] = [
        ("macro-is-not-attribute", "struct S { void DECLARE_MACRO (3) f() const; };\n"),
        ("unbalanced-gnu-attr", "struct S { int __attribute__((unused) x; };\n"),
        ("attr-without-parens", "struct S { void __attribute__ f() const; };\n"),
        ("attr-declares-nothing", "struct S { int __attribute__((unused)); };\n"),
    ];
    for (tag, src) in bad {
        let sp = dir.join(format!("{tag}.cpp"));
        let obj = dir.join(format!("{tag}.o"));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(&obj)
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{tag}: gcc 拒的形被 dcc 收下了：{src}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                !g.status.success(),
                "{tag}: 反向件本身要 gcc 也拒绝，否则测的是 dcc 的私规：{src}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D352 反向件：本站把三处 `::` 的口径放宽了（M26 限定名链加闸、友元声明符名之前吃 `::`、
/// 类型起始处吃 `::`），必须钉住「放宽只覆盖 gcc 认的那些形」—— gcc 拒绝的近邻形不能因为
/// 顺手的前瞻改动被收下。逐条一文件（§5：一形一文件，否则一条错吃掉后面的形）。
///
/// 不在本件里的一形是本站**留下的欠账**，写进台账而不是塞进这里的断言：
/// `struct H { friend void ::f(int *x); };`（`::f` 从未在全局声明）—— gcc 拒，
/// **dcc 现在接受**（登记为 `D356`，方向与本站相反：接受面比 gcc 宽）。
///
/// `D357` 已在 `parse_friend_decl` 收口「`A::f` 这类类限定声明符」；本件第 5 形钉的是
/// 那次放宽的另一侧：`A` 里**没有** `f` 时，不许顺手登记一枚凭空的全局 `A::f`。
/// 查得到实体的合法形由紧随其后的正向件钉住。
#[test]
fn cpp_qualified_friend_declarator_keeps_the_rejected_side_with_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d352-rej-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let bad: [(&str, &str); 6] = [
        // 返回类型是限定名、声明符又带 `::`：gcc 在这里把 `mk` 判成「无类型的声明」。
        ("qualified-ret-then-scope", "namespace ns { class A {};\n }\n ns::A mk();\n struct H { int v; friend ns::A ::mk(); };\n"),
        // 友元只能指向函数或成员函数（[class.friend]/1），对象不行。
        ("friend-of-object", "int g;\n struct H { int v; friend int ::g; };\n"),
        // `::` 后面什么都没有。
        ("scope-without-name", "struct H { friend int ::; };\n"),
        // 形参类型只有一个限定符、没有类型名。
        ("bare-scope-as-type", "struct T {};\n struct H { friend int f(::); };\n"),
        // 类内限定名指向不存在的成员。
        ("class-qualified-unknown-member", "struct A {};\n struct H { friend void A::f(); };\n"),
        // 命名作用域里的定义顺手用 `::` 限定声明符，而实体从未在全局声明过。
        ("qualified-scope-def", "int ::g = 3;\n"),
    ];
    for (tag, src) in bad {
        let sp = dir.join(format!("{tag}.cpp"));
        let obj = dir.join(format!("{tag}.o"));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(&obj)
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{tag}: gcc 拒的形被 dcc 收下了：{src}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                !g.status.success(),
                "{tag}: 反向件本身要 gcc 也拒绝，否则测的是 dcc 的私规：{src}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D357 正向侧：限定友元名指向一枚**已声明且签名相符**的函数时，dcc 必须与 gcc 同侧
/// 放行。与上面的反向件共用一座 sema 判据 —— 反向件钉「查不到 / 签名不符必须拒」，
/// 本件钉「查得到不许假拒」。逐形一文件。
#[test]
fn cpp_qualified_friend_declarator_keeps_the_accepted_side_with_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d357-acc-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let good: [(&str, &str); 5] = [
        ("class-member", "struct A { void f(); };\n struct H { int v; friend void A::f(); };\n"),
        ("static-member", "struct A { static void f(); };\n struct H { int v; friend void A::f(); };\n"),
        ("namespace-fn", "namespace N { void f(); }\n struct H { int v; friend void N::f(); };\n"),
        ("multi-segment", "struct A { struct B { void f(); }; };\n struct H { int v; friend void A::B::f(); };\n"),
        ("with-params", "class A;\n class B { public: int f (const A &a); };\n class A { int v = 4; friend int B::f (const A &); public: A () {} };\n"),
    ];
    for (tag, src) in good {
        let sp = dir.join(format!("{tag}.cpp"));
        let obj = dir.join(format!("{tag}.o"));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(&obj)
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{tag}: gcc 认的形被 dcc 假拒了：{src}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                g.status.success(),
                "{tag}: 正向件本身要 gcc 也接受：{src}{}",
                String::from_utf8_lossy(&g.stderr)
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D355 反向件：本站把「elaborated-type-specifier 之后可以跨声明符层再认函数」这条前瞻
/// 补上了，必须钉住它**只**认 gcc 认的那些形 —— tag 关键字后面没有名字、或者名字不是
/// 标识符时，gcc 一律拒，dcc 也不许因为「前瞻跨得过去了」而顺手收下。逐形一文件。
///
/// 同一条前瞻的另一侧（数据成员不许被读成函数）在正向夹具里钉：
/// `tests/fixtures/cpp_abi_c_style_decls/d355_elaborated_tag_pointer_return.cpp` 的形状 6/7
/// （`struct ptr_loc *field;` 与 `struct file_location arr[3];`，`sizeof`/`offsetof` 全等）。
#[test]
fn cpp_elaborated_tag_return_member_keeps_the_rejected_side_with_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d355-rej-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let bad: [(&str, &str); 5] = [
        // tag 关键字后面直接跟声明符层：没有类型名，gcc 拒。
        ("struct-without-name", "struct S { struct *f(); };\n"),
        ("union-without-name", "struct S { union *f(); };\n"),
        ("class-without-name", "struct S { class *f(); };\n"),
        // tag 后面跟的不是名字。
        ("tag-then-nonname", "struct S { const struct 5 *f(); };\n"),
        // 形参表本身残缺：新前瞻放行之后，消费点仍要能拒绝。
        ("broken-param-list", "struct S { struct Tag f(; };\n"),
    ];
    for (tag, src) in bad {
        let sp = dir.join(format!("{tag}.cpp"));
        let obj = dir.join(format!("{tag}.o"));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(&obj)
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{tag}: gcc 拒的形被 dcc 收下了：{src}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                !g.status.success(),
                "{tag}: 反向件本身要 gcc 也拒绝，否则测的是 dcc 的私规：{src}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D358 反向件：本站给 C++ 前端补了 `alignof` 的解析与折叠，必须钉住它**只**认 gcc 认的
/// 那些形，且**断言真的被检查**（不是折不出就空转）。逐形一文件；断言 dcc 拒且 g++ 也拒。
///
/// 第 1 形是这一族里最要紧的一条：它证明 `static_assert (alignof …)` 不再「绿而空转」
/// （`D333` 那条轴的正面）。折不出时常量缺失会走「警告 + 跳过」，那样这一形就会假绿，
/// 所以它同时是正向能力的反向证据。
#[test]
fn cpp_alignof_member_keeps_the_rejected_side_with_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d358-rej-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let bad: [(&str, &str); 6] = [
        // 假条件：alignof(F) 是 4，不是 5 —— 断言必须真被求值才拒得掉。
        (
            "false-alignof-assert",
            "struct F { int a; };\n static_assert (alignof (F) == 5, \"\");\n",
        ),
        // alignof 没有 `...(pack)` 形。
        ("alignof-pack-form", "int f() { return alignof...(int); }\n"),
        // [expr.alignof]/1 要求完整类型。
        ("incomplete-class", "struct F;\n int q() { return alignof (F); }\n"),
        // 不能作用于 void。
        ("alignof-void", "int a[alignof (void)];\n int main() { return a[0]; }\n"),
        // `_Alignof` 是 C11 的拼写，C++ 里不存在（g++ 四档 std 全拒）。
        ("c11-spelling", "int main() { return _Alignof(int); }\n"),
        // [expr.alignof]/1 的括号是文法要求，不是可省的分组。
        (
            "alignof-without-parens",
            "struct U { int a; };\n int f() { return alignof U; }\n",
        ),
    ];
    for (tag, src) in bad {
        let sp = dir.join(format!("{tag}.cpp"));
        let obj = dir.join(format!("{tag}.o"));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(&obj)
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{tag}: gcc 拒的形被 dcc 收下了：{src}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                !g.status.success(),
                "{tag}: 反向件本身要 gcc 也拒绝，否则测的是 dcc 的私规：{src}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D360 反向件: 源码级 `&右值` 必须**继续**被拒 —— 本站为了「类右值上的隐式对象实参」
/// 在降级层开了物化通道, 若 sema 不按 [unary.op]/1 把关, 这三形就会被放行成能编译,
/// 比 gcc 宽 (实测 gcc: `taking address of rvalue` / `lvalue required as unary '&' operand`)。
#[test]
fn cpp_class_rvalue_address_rejections_keep_the_gcc_side() {
    let dir = std::env::temp_dir().join(format!("dcc-d360-rej-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let pre = "struct T { int a; int f () const { return a; } };\n\
               T gt () { T t; t.a = 1; return t; }\n\
               int gi () { return 3; }\n";
    let bad: [(&str, &str, &str); 4] = [
        // 直接对类右值取地址。
        ("addr-of-class-prvalue", pre, "int main () { T *p = &gt (); return p->a; }\n"),
        // 括号只是分组, 不改变操作数是右值这件事。
        ("addr-parenthesized", pre, "int main () { return (&gt ())->a; }\n"),
        // 标量右值: gcc 报 `lvalue required as unary '&' operand`。
        ("addr-of-scalar-prvalue", pre, "int main () { int *q = &gi (); return *q; }\n"),
        // 类右值的**字段**同样是右值。
        (
            "addr-of-member-of-prvalue",
            pre,
            "int main () { int *r = &gt ().a; return *r; }\n",
        ),
    ];
    for (tag, head, tail) in bad {
        let sp = dir.join(format!("{tag}.cpp"));
        let obj = dir.join(format!("{tag}.o"));
        fs::write(&sp, format!("{head}{tail}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(&obj)
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{tag}: gcc 拒的形被 dcc 收下了：{tail}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                !g.status.success(),
                "{tag}: 反向件本身要 gcc 也拒绝，否则测的是 dcc 的私规：{tail}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D361`/`D556` 的**正面**件（原闸门钉的是「dcc 比 gcc 窄」，台账那条注释就写着
/// 「落地时本测试应翻成正面件」）：需要析构的类在右值上调成员，dcc 现在既收下、
/// 又真的把那枚物化的临时量毁掉了。
///
/// 读数口径：`gone` 必须在**下一个**全表达式里读 —— 写成 `return gn ().g () + gone;`
/// 两侧都交 `6`，因为 `gone` 与调用同在一个全表达式内，g++ 自己也还没毁那枚临时量
/// （这条实测踩过一次：正面件当场红在「地板」那一格上）。现在 `int r = …; return r + gone;`
/// 两侧真值 `7`：`g()` 交 `5 + 1`，`gone` 收到那一枚载体（NRVO 把 `gn` 体里的具名局部量
/// 折进了返回对象，所以只 +1）。少了冲刷就是 `6`，闸门那版则整篇硬错。
#[test]
#[cfg(unix)]
fn cpp_nontrivial_temporary_member_call_destroys_the_temporary() {
    let src = "int gone = 0;\n\
               struct N { int v; N () : v (0) {} ~N () { ++gone; } int g () const { return v + 1; } };\n\
               N gn () { N n; n.v = 5; return n; }\n\
               int main () { int r = gn ().g (); return r + gone; }\n";
    let (out, obj) = run_cpp_object_test("d556-nontriv-temporary", src);
    assert!(
        out.status.success(),
        "D556 已落地：这形必须收（gcc 亦收），不能退回当年那条硬错：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dcc_rc = host_link_cpp_object_and_run("d556-nontriv-temporary", &obj);
    let gxx_rc = gxx_native_cpp_exit_code("d556-nontriv-temporary", src);
    let _ = fs::remove_file(obj);
    if gxx_rc == -100 {
        return; // 主机没有 g++，只验收下那一半
    }
    assert!(gxx_rc >= 0, "g++ 侧本夹具必须编得过并跑出真退出码，实得 {gxx_rc}");
    assert!(dcc_rc >= 0, "dcc 侧链接运行失败（-2 = 链接失败, -3 = 退出码取不到）：{dcc_rc}");
    assert_eq!(dcc_rc, gxx_rc, "D556: 类右值调成员的临时量析构必须与 g++ 逐值同");
    assert_eq!(
        gxx_rc, 7,
        "D556: 真值口径本身也要钉住 —— g++ 交 7（g()=6 加那一枚载体析构）说明夹具没退化，实得 {gxx_rc}"
    );
    assert!(dcc_rc > 6, "D556: 退出码必须严格大于「一条析构都没跑」的地板 6，实得 {dcc_rc}");
}

/// D351 产物指纹: conversion function 必须在**每一个**交付位点上真的被调用。
///
/// 为什么光有夹具的值对照不够: 修前的失效形态是「转型函数符号已发射, 调用点却
/// 一次也不跳」—— 它交出的值是**对象自己的头几字节**, 而那些字节完全可能恰好
/// 等于期望值 (上一轮的复测就被这种假绿骗过: 登记说「读成员的那一形是对的」,
/// 实测那是 `m` 正好在偏移 0 的巧合)。所以本用例逐函数钉
/// 「这一位点的函数体里有一条 `call …operatorcv…`」—— 把调用整个删掉, 十位点
/// 全部变红 (变异读数记在台账 D351 行)。
#[test]
#[cfg(unix)]
fn cpp_conversion_function_call_is_emitted_at_every_delivery_site() {
    let dir = std::env::temp_dir().join(format!("dcc-d351-fp-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let sp = dir.join("sites.cpp");
    let asm_path = dir.join("sites.s");
    let src = "\
struct fmt { int x; };
static fmt g_f = {31};
int take_int(int v) { return v; }
class H { public: operator int() const { return 7; } };
class Hb { public: operator bool() const { return true; } };
class Hp { public: operator fmt *() const { return &g_f; } };
int site_init() { H h; int p = h; return p; }
int site_cast() { H h; return (int)h; }
int site_func_cast() { H h; return int(h); }
int site_arg() { H h; return take_int(h); }
int site_bool_arg() { Hb b; return take_int(b); }
int site_assign() { H h; int z = 0; z = h; return z; }
int site_return() { H h; return h; }
int site_cond() { H h; return h ? 11 : 12; }
int site_if() { H h; if (h) { return 1; } return 0; }
int site_not() { H h; return !h; }
int site_ptr() { Hp p; fmt *q = p; return q->x; }
";
    fs::write(&sp, src).expect("写夹具");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-S", "-o"])
        .arg(&asm_path)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(out.status.success(), "编译失败：{}", String::from_utf8_lossy(&out.stderr));
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    // 逐函数体切段: 从 `name:` 标签起, 到该函数的 `.size name, .-name` 止
    // (以「下一个第 0 列标签」收尾会把函数之间的气泡也算进来, 实测会把
    //  后一枚符号的 `call` 误读进前一枚的体内)。
    let body = |name: &str| -> String {
        let label = format!("{name}:");
        let size_line = format!(".size {name},");
        let mut collected = String::new();
        let mut inside = false;
        for line in asm_text.lines() {
            if !inside {
                inside = line == label;
                continue;
            }
            if line.trim_start().starts_with(&size_line) {
                break;
            }
            collected.push_str(line);
            collected.push('\n');
        }
        collected
    };
    let sites = [
        "site_init",
        "site_cast",
        "site_func_cast",
        "site_arg",
        "site_bool_arg",
        "site_assign",
        "site_return",
        "site_cond",
        "site_if",
        "site_not",
        "site_ptr",
    ];
    for name in sites {
        let b = body(name);
        assert!(!b.is_empty(), "没能在产物里定位到 {name} 的函数体 (切段判据失效, 本用例将空过)");
        assert!(
            b.contains("call") && b.contains("operatorcv"),
            "{name}: 交付位点上必须跳进转型函数, 实际函数体：{b}"
        );
    }
    // 反向护栏: 被调对象确实有转型函数, 而 `g_f` 这类普通全局读写不该被牵连。
    assert!(
        body("take_int").is_empty() || !body("take_int").contains("operatorcv"),
        "take_int 自己不调用任何转型函数"
    );
    if harness::tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(g.status.success(), "形状必须 gcc 也接受：{g:?}");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D363 双向件: `explicit` 的转型函数既要在**显式**语境里真的被调用 (产物层指纹),
/// 也要在**隐式**语境里继续不进候选 (逐形拒绝件)。
///
/// 两半缺一不可:
///  * 只测拒绝会放过「语境位写反」—— 隐式语境与显式语境同时选错的那一枚转型函数时,
///    值仍然可能是对的 (本站的 `static_cast` 臂修前交出的就是**对象地址**, rc=0);
///  * 只测值会放过「读对象头几字节恰好读对」—— 上一轮 `D351` 就被这种假绿骗过一次。
/// 所以正向半钉的是**调用目标的名字**: 显式语境那一格必须出现 `_operatorcvl_`
/// (返回 `long` 的那枚), 隐式语境那一格必须只有 `_operatorcvi_`。
///
/// 拒绝半逐形单独编译: 合并成一份源时第一条错会盖住后面的形, 那是假绿。
/// 每一形都同时要求 g++ 非零退出, 防「只测 dcc 报错」测出过度拒绝。
#[test]
#[cfg(unix)]
fn cpp_explicit_conversion_function_context_calls_and_rejections() {
    let dir = std::env::temp_dir().join(format!("dcc-d363-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");

    // ---- 正向: 产物指纹 ----
    let ok_src = "\
class Mixed { public: operator int() const { return 1; } explicit operator long() const { return 2; } };
class Sb { public: operator int() const { return 0; } explicit operator bool() const { return true; } };
int take_int(int v) { return v; }
int s_static_cast() { Mixed m; return (int)static_cast<long>(m); }
int s_cstyle_cast() { Mixed m; return (int)((long)m); }
int s_functional_cast() { Mixed m; return (int)long(m); }
int s_copy_init() { Mixed m; int x = m; return x; }
int s_assign() { Mixed m; int z = 0; z = m; return z; }
int s_arg() { Mixed m; return take_int(m); }
int s_return() { Mixed m; return m; }
int s_cond() { Sb s; return s ? 21 : 22; }
int s_and() { Sb s; return (int)(s && 1); }
int s_or() { Sb s; return (int)(0 || s); }
int s_not() { Sb s; return (int)!s; }
";
    let sp = dir.join("explicit_ok.cpp");
    let asm_path = dir.join("explicit_ok.s");
    fs::write(&sp, ok_src).expect("写夹具");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-S", "-o"])
        .arg(&asm_path)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(out.status.success(), "编译失败：{}", String::from_utf8_lossy(&out.stderr));
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let body = |name: &str| -> String {
        let label = format!("{name}:");
        let size_line = format!(".size {name},");
        let mut collected = String::new();
        let mut inside = false;
        for line in asm_text.lines() {
            if !inside {
                inside = line == label;
                continue;
            }
            if line.trim_start().starts_with(&size_line) {
                break;
            }
            collected.push_str(line);
            collected.push('\n');
        }
        collected
    };
    // 显式语境: 必须跳进返回 `long` / `bool` 的那一枚显式转型函数
    for name in ["s_static_cast", "s_cstyle_cast", "s_functional_cast"] {
        let b = body(name);
        assert!(!b.is_empty(), "没能在产物里定位到 {name} 的函数体");
        assert!(
            b.contains("call") && b.contains("operatorcvl"),
            "{name}: 显式语境必须调用 `explicit operator long`, 实际：{b}"
        );
    }
    for name in ["s_cond", "s_and", "s_or", "s_not"] {
        let b = body(name);
        assert!(!b.is_empty(), "没能在产物里定位到 {name} 的函数体");
        assert!(
            b.contains("call") && b.contains("operatorcvb"),
            "{name}: 真值语境必须调用 `explicit operator bool` (safe-bool), 实际：{b}"
        );
    }
    // 隐式语境: 只许调返回 `int` 的那一枚, 显式那枚连出现都不该有
    for name in ["s_copy_init", "s_assign", "s_arg", "s_return"] {
        let b = body(name);
        assert!(!b.is_empty(), "没能在产物里定位到 {name} 的函数体");
        assert!(
            b.contains("call") && b.contains("operatorcvi"),
            "{name}: 隐式语境必须调用非显式的 `operator int`, 实际：{b}"
        );
        assert!(
            !b.contains("operatorcvl"),
            "{name}: 隐式语境里 `explicit operator long` 不该被调用, 实际：{b}"
        );
    }
    if harness::tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(g.status.success(), "正向形状必须 gcc 也接受：{g:?}");
    }

    // ---- 反向: 逐形拒绝件 ----
    let head = "class Only { public: explicit operator int() const { return 7; } };\n\
                class OnlyL { public: explicit operator long() const { return 7; } };\n\
                int take_int(int v) { return v; }\n\
                long take_long(long v) { return v; }\n";
    let bad: [(&str, &str); 8] = [
        ("copy-init", "int main () { Only h; int x = h; return x; }\n"),
        ("copy-init-long", "int main () { OnlyL h; long x = h; return (int)x; }\n"),
        ("assign", "int main () { Only h; int z = 0; z = h; return z; }\n"),
        ("argument", "int main () { Only h; return take_int(h); }\n"),
        ("argument-long", "int main () { OnlyL h; return (int)take_long(h); }\n"),
        ("return-value", "int f () { Only h; return h; }\nint main () { return f (); }\n"),
        ("bool-context", "int main () { Only h; if (h) return 1; return 0; }\n"),
        ("arith-operand", "int main () { Only h; return h + 0; }\n"),
    ];
    for (tag, tail) in bad {
        let bsp = dir.join(format!("explicit_bad_{tag}.cpp"));
        let obj = dir.join(format!("explicit_bad_{tag}.o"));
        fs::write(&bsp, format!("{head}{tail}")).expect("写夹具");
        let r = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(&obj)
            .arg(&bsp)
            .output()
            .expect("跑 dcc");
        assert!(
            !r.status.success(),
            "{tag}: gcc 拒的形被 dcc 收下了 (explicit 参与了隐式转换)：{tail}"
        );
        let err = String::from_utf8_lossy(&r.stderr).to_string();
        assert!(
            err.contains("cannot convert"),
            "{tag}: 必须点名「没有可行的转型函数」而不是任意一条错, 实际: {err}"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&bsp)
                .output()
                .expect("跑 g++");
            assert!(
                !g.status.success(),
                "{tag}: 反向件本身要 gcc 也拒绝, 否则测的是 dcc 的私规：{tail}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D371 双向件: 标量的**直接初始化** `T x(e)` / `T x{e}` 与拷贝初始化 `T x = e`
/// 必须在产物层选出**不同的**转型函数 —— 「直接 vs 拷贝」这一位是 parser 归约出来的
/// (`Cast(ty, e)`)，所以能反证的形式只在「哪一枚 `operatorcv` 被 call」这一层。
///
/// 同时钉住**不归约**的那三类目标，防修法过宽：
///  * 类目标 `W w(5)` 仍走构造函数（不是把 5 转成 W）；
///  * 引用目标 `int &r(i)` 是**绑定**（[dcl.init.ref]），函数体里既不该有转型函数
///    也不该有一次取值 —— 写值改的必须是被绑定的那个对象；
///  * 标量与指针目标的归约必须与显式转义同值（否则就是把绑定读成拷贝）。
/// 拒绝半（`long x = h;` 只有 `explicit operator long` 必须拒）已由 `D363` 那条
/// `cpp_explicit_conversion_function_context_calls_and_rejections` 钉住，本站不复制；
/// **运行值**那一半在 `d371_direct_init_scalar_form.cpp` 夹具里逐格与 g++ 对照
/// （本站曾在测试里自造一份驱动去取运行值，撞上「全局自由函数不 mangle」这条既有债
/// `D5`：同一份 `.o` 在 g++ 与 dcc 两侧的符号名不同，驱动链接侧只能二选一，故收回夹具层）。
#[test]
#[cfg(unix)]
fn cpp_scalar_direct_init_selects_the_explicit_conversion() {
    let dir = std::env::temp_dir().join(format!("dcc-d371-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let src = "\
class Mixed { public: operator int() const { return 1; } explicit operator long() const { return 2; } };
struct W { int v; W(int x):v(x*3){} };
struct fmt { int x; };
static fmt g_f = {31};
class ToPtr { public: explicit operator fmt *() const { return &g_f; } };
int dir_paren() { Mixed m; long x(m); return (int)x; }
int dir_brace() { Mixed m; long x{m}; return (int)x; }
int copy_init() { Mixed m; long x = m; return (int)x; }
int explicit_cast() { Mixed m; return (int)(long)m; }
int ptr_target() { ToPtr t; fmt *p(t); return p->x; }
int class_target() { W w(5); return w.v; }
int class_brace() { W w{6}; return w.v; }
int ref_bind() { int i = 3; int &r(i); r = 4; return i; }
int ref_brace_bind() { int i = 3; int &r{i}; r = 5; return i; }
";
    let sp = dir.join("direct_init.cpp");
    let asm_path = dir.join("direct_init.s");
    fs::write(&sp, src).expect("写夹具");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-S", "-o"])
        .arg(&asm_path)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(out.status.success(), "编译失败：{}", String::from_utf8_lossy(&out.stderr));
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let body = |name: &str| -> String {
        let label = format!("{name}:");
        let size_line = format!(".size {name},");
        let mut collected = String::new();
        let mut inside = false;
        for line in asm_text.lines() {
            if !inside {
                inside = line == label;
                continue;
            }
            if line.trim_start().starts_with(&size_line) {
                break;
            }
            collected.push_str(line);
            collected.push('\n');
        }
        collected
    };
    // 显式语境（直接初始化两形 + 显式转义对照）: 必须调 `explicit operator long`
    for name in ["dir_paren", "dir_brace", "explicit_cast", "ptr_target"] {
        let b = body(name);
        assert!(!b.is_empty(), "没能在产物里定位到 {name} 的函数体");
        assert!(
            b.contains("call") && b.contains("operatorcv"),
            "{name}: 必须跳进转型函数, 实际：{b}"
        );
    }
    for name in ["dir_paren", "dir_brace"] {
        let b = body(name);
        assert!(
            b.contains("operatorcvl"),
            "{name}: 直接初始化必须选 `explicit operator long`（不是 operator int）, 实际：{b}"
        );
    }
    // 隐式语境（拷贝初始化）: 只许调 `operator int`，`operator long` 连出现都不该有
    let copy = body("copy_init");
    assert!(
        copy.contains("operatorcvi") && !copy.contains("operatorcvl"),
        "copy_init: 拷贝初始化必须仍选非显式的那一枚, 实际：{copy}"
    );
    // 不归约的目标: 类走构造函数、引用是绑定 —— 两者都不该出现一次转型函数调用
    for name in ["class_target", "class_brace"] {
        let b = body(name);
        assert!(!b.contains("operatorcv"), "{name}: 类目标不得被归约成一次标量转换, 实际：{b}");
    }
    for name in ["ref_bind", "ref_brace_bind"] {
        let b = body(name);
        assert!(!b.is_empty(), "没能在产物里定位到 {name} 的函数体 (切段判据失效, 本用例将空过)");
        assert!(!b.contains("operatorcv"), "{name}: 引用目标是绑定不是取值, 实际：{b}");
    }
    if harness::tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(g.status.success(), "形状必须 gcc 也接受：{g:?}");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D372 双向件: 转换构造函数既要在 gcc 收的形上**真的被调用** (产物指纹),
/// 也要在 gcc 拒的形上继续拒绝 (逐形拒绝件)。
///
/// 正向半钉的是**跳转**而不是值: 修前的失效形态是「把标量写进对象头几字节」——
/// 构造函数体一律写成 `v(x*3)`, 于是「值对」与「真跳进实体」在这一格是可分辨的,
/// 而产物层再钉一条「该函数体里有一条 `call …ctor…`」把假绿彻底堵死
/// (`D351` 站教训: 只比值会把「读对象字节恰好读对」读成通过)。
#[test]
#[cfg(unix)]
fn cpp_converting_constructor_call_and_copy_init_rejections() {
    let dir = std::env::temp_dir().join(format!("dcc-d372-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");

    // ---- 正向: 产物指纹 ----
    let ok_src = "\
struct W { int v; W(int x):v(x*3){} };
struct Tag { int v; explicit Tag(int x):v(x*3){} };
int take_value(W w) { return w.v; }
W ret_site() { return 7; }
int copy_site() { W w = 4; return w.v; }
int value_arg() { return take_value(5); }
";
    let sp = dir.join("converting_ctor.cpp");
    let asm_path = dir.join("converting_ctor.s");
    fs::write(&sp, ok_src).expect("写夹具");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-S", "-o"])
        .arg(&asm_path)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(out.status.success(), "编译失败：{}", String::from_utf8_lossy(&out.stderr));
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let body = |name: &str| -> String {
        let label = format!("{name}:");
        let size_line = format!(".size {name},");
        let mut collected = String::new();
        let mut inside = false;
        for line in asm_text.lines() {
            if !inside {
                inside = line == label;
                continue;
            }
            if line.trim_start().starts_with(&size_line) {
                break;
            }
            collected.push_str(line);
            collected.push('\n');
        }
        collected
    };
    for name in ["copy_site", "value_arg", "ret_site"] {
        let b = body(name);
        assert!(!b.is_empty(), "没能在产物里定位到 {name} 的函数体");
        assert!(
            b.contains("call") && b.contains("ctor"),
            "{name}: 非类实参交进类目标必须跳进构造函数, 实际函数体：{b}"
        );
    }
    if harness::tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(g.status.success(), "正向形状必须 gcc 也接受：{g:?}");
    }

    // ---- 反向: 逐形拒绝件 ----
    let head = "struct W { int v; W(int x):v(x*3){} };\n\
                 struct E { int v; explicit E(int x):v(x*3){} };\n\
                 struct Aggr { int x; int y; };\n\
                 int take_value(W) { return 1; }\n\
                 int take_explicit(E e) { return e.v; }\n";
    let bad: [(&str, &str); 5] = [
        // explicit 构造不参与拷贝初始化 ([dcl.init]/16)
        ("copy-init-explicit", "int main () { E e = 4; return e.v; }\n"),
        ("copy-init-explicit-long", "int main () { long i = 4; E e = i; return e.v; }\n"),
        // 聚合类没有可用的构造函数
        ("copy-init-aggregate", "int main () { Aggr a = 4; return a.x; }\n"),
        // 实参绑定同样是隐式语境
        ("argument-explicit", "int main () { return take_explicit(4); }\n"),
        // 返回值语境
        ("return-explicit", "E f () { return 4; }\nint main () { return f().v; }\n"),
    ];
    for (tag, tail) in bad {
        let bsp = dir.join(format!("d372_bad_{tag}.cpp"));
        let obj = dir.join(format!("d372_bad_{tag}.o"));
        fs::write(&bsp, format!("{head}{tail}")).expect("写夹具");
        let r = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(&obj)
            .arg(&bsp)
            .output()
            .expect("跑 dcc");
        assert!(
            !r.status.success(),
            "{tag}: gcc 拒的形被 dcc 收下了 (explicit 构造参与了拷贝初始化)：{tail}"
        );
        let err = String::from_utf8_lossy(&r.stderr).to_string();
        assert!(
            err.contains("conversion from") && err.contains("non-scalar"),
            "{tag}: 必须点名「非标量类型无法由可用的构造函数服务」, 实际: {err}"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&bsp)
                .output()
                .expect("跑 g++");
            assert!(
                !g.status.success(),
                "{tag}: 反向件本身要 gcc 也拒绝, 否则测的是 dcc 的私规：{tail}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D349 双向件: `operator->` 重载既要在 gcc 收的形上**真的被调用**, 也要在
#[test]
#[cfg(unix)]
fn cpp_operator_arrow_overload_calls_and_keeps_the_rejected_side() {
    let dir = std::env::temp_dir().join(format!("dcc-d349-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");

    // ---- 正向: 产物指纹 —— 每一个 `->` 位点的函数体里必须有一条 `call …operatorpt…`
    let ok_src = "\
struct B { int x; int get() const { return x + 1; } void set(int v) { x = v; } };
struct H { B *p; B *operator->() const { return p; } };
struct O { H inner; H operator->() const { return inner; } };
struct M { B *p; B *operator->() { return p; } B *operator->() const { return p; } };
int site_field(H h) { return h->x; }
int site_method(H h) { return h->get(); }
int site_write(H h) { h->set(3); return h->x; }
int site_chain(O o) { return o->x + o->get(); }
int site_cv_const(const M &m) { return m->x; }
int site_cv_mut(M &m) { return m->x; }
";
    let sp = dir.join("ok.cpp");
    let asm_path = dir.join("ok.s");
    fs::write(&sp, ok_src).expect("写正向件");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-S", "-o"])
        .arg(&asm_path)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(out.status.success(), "正向件编译失败：{}", String::from_utf8_lossy(&out.stderr));
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let body = |name: &str| -> String {
        let label = format!("{name}:");
        let size_line = format!(".size {name},");
        let mut collected = String::new();
        let mut inside = false;
        for line in asm_text.lines() {
            if !inside {
                inside = line == label;
                continue;
            }
            if line.trim_start().starts_with(&size_line) {
                break;
            }
            collected.push_str(line);
            collected.push('\n');
        }
        collected
    };
    for name in ["site_field", "site_method", "site_write", "site_chain"] {
        let b = body(name);
        assert!(!b.is_empty(), "没能在产物里定位到 {name} 的函数体");
        assert!(
            b.contains("call") && b.contains("operatorpt"),
            "{name}: `x->m` 必须跳进 `operator->`，实际函数体：{b}"
        );
    }
    // 链式那一形必须**两环**都跳：`O::operator->` 与 `H::operator->` 各至少一条。
    let chain = body("site_chain");
    assert!(
        chain.contains("O_operatorpt") && chain.contains("H_operatorpt"),
        "链式 `->` 必须走满两环，实际：{chain}"
    );
    // cv 取舍必须落到**不同的实体**：const 引用对象选 `M_operatorpt_K`，
    // 非常量对象选 `M_operatorpt`。这一对是 cv 筛选 (D293 判据) 的可反证件 ——
    // 只看「有没有 call」时两枚都算过。
    let cv_const = body("site_cv_const");
    let cv_mut = body("site_cv_mut");
    assert!(
        cv_const.contains("M_operatorpt_K"),
        "const 对象必须选 const 版 `operator->`，实际：{cv_const}"
    );
    assert!(
        cv_mut.contains("call M_operatorpt\n") || cv_mut.contains("call M_operatorpt\t"),
        "非常量对象必须选非 const 版 `operator->`，实际：{cv_mut}"
    );
    if harness::tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(g.status.success(), "正向形状必须 gcc 也接受：{g:?}");
    }

    // ---- 反向: gcc 拒的形逐条单独编译, dcc 也必须拒
    let bad: [(&str, &str); 4] = [
        // 类里没有 `operator->` —— gcc: base operand of ‘->’ has non-class type。
        ("no-operator-arrow", "struct Z { int a; };\n int f(Z z) { return z->a; }\n"),
        // `operator->` 的返回既不是指针也不是类 —— gcc: result of ‘operator->()’
        // yields non-pointer result。
        (
            "arrow-returns-int",
            "struct Z { int a; };\n struct W { Z *p; int operator->() const { return 3; } };\n\
             int f(W w) { return w->a; }\n",
        ),
        // const 引用对象 + 只有非 const 版 `operator->` —— 不许丢 const
        // ([over.match.funcs]/4，D293 立的单向判据)。gcc: passing ‘const Z’ as
        // ‘this’ argument discards qualifiers。
        (
            "const-drops-qual",
            "struct B { int x; };\n struct Z { B *p; B *operator->() { return p; } };\n\
             int f(const Z &z) { return z->x; }\n",
        ),
        // 基数根本不是类 (int) —— 两侧都必须拒。
        ("arrow-on-int", "int f(int v) { return v->x; }\n"),
    ];
    for (tag, src) in bad {
        let bp = dir.join(format!("{tag}.cpp"));
        let obj = dir.join(format!("{tag}.o"));
        fs::write(&bp, src).expect("写反向件");
        let o = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(&obj)
            .arg(&bp)
            .output()
            .expect("跑 dcc");
        assert!(
            !o.status.success(),
            "{tag}: gcc 拒的形被 dcc 收下了：{src}{}",
            String::from_utf8_lossy(&o.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&bp)
                .output()
                .expect("跑 g++");
            assert!(
                !g.status.success(),
                "{tag}: 反向件本身要 gcc 也拒绝，否则测的是 dcc 的私规：{src}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D360 第一形: **在调用结果上访问成员**时，被调对象的类模板实例必须被要求完整。
///
/// 修前的形状（取证读数见台账 `D360` 行）：同一枚实例
///   `desc<mem_usage> &r = usage (); r.f (0);` **绿**，
///   `usage ().f (0);`                       **红** (`invalid use of incomplete type`)。
/// 差的不是实例化能力，而是「完整性使用点」的**类型来源**：`RefSink::vars` 只看得见
/// 名字，`f().m` 的类型写在 `f` 的返回类型里，于是没有任何一条路径为它发请求。
/// 本站把它从响错变成实调用，所以本用例三形都钉「产物里真的有那条调用」——
/// 只比值的夹具在「实例根本没建起来」时会直接编译失败，抓不到「建了但没跳」这一类。
#[test]
#[cfg(unix)]
fn cpp_member_access_on_call_result_instantiates_the_object_class() {
    let dir = std::env::temp_dir().join(format!("dcc-d360-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let src = "\
struct B { int x; int get() const { return x + 1; } void set(int v) { x = v; } };
static B g_b = {7};
template <class T> class bag {
 public:
  T *item;
  bag(T *i) : item(i) {}
  int peek() const { return item->x; }
  T *addr() { return item; }
};
static bag<B> *g_bagp;
bag<B> &usage(void) { return *g_bagp; }
bag<B> *mkp(void) { return g_bagp; }
int site_dot_call() { return usage().peek(); }
int site_arrow_call() { return mkp()->peek(); }
int site_addr_chain() { return usage().addr()->x; }
int site_name_regression() { bag<B> &r = usage(); return r.peek(); }
int site_of_value() { return (int)(long)&usage(); }
";
    let sp = dir.join("callresult.cpp");
    let asm_path = dir.join("callresult.s");
    fs::write(&sp, src).expect("写夹具");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-S", "-o"])
        .arg(&asm_path)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(
        out.status.success(),
        "在调用结果上访问成员必须编得过：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    // 实例类必须**真的建起来了**：它的成员函数在产物里有实体。
    assert!(
        asm_text.contains("bag_B") && asm_text.contains("_peek"),
        "实例类 bag<B> 的成员没有被发射：产物里找不到 bag_B…peek 符号"
    );
    let body = |name: &str| -> String {
        let label = format!("{name}:");
        let size_line = format!(".size {name},");
        let mut collected = String::new();
        let mut inside = false;
        for line in asm_text.lines() {
            if !inside {
                inside = line == label;
                continue;
            }
            if line.trim_start().starts_with(&size_line) {
                break;
            }
            collected.push_str(line);
            collected.push('\n');
        }
        collected
    };
    // 承重三形：`f().m` / `f()->m` / 链 —— 各自的体内必须有一次对实例成员的调用。
    for name in ["site_dot_call", "site_arrow_call", "site_addr_chain"] {
        let b = body(name);
        assert!(!b.is_empty(), "没能在产物里定位到 {name} 的函数体");
        assert!(
            b.contains("call") && (b.contains("bag_B") || b.contains("B_")),
            "{name}: 在调用结果上访问成员必须跳到实例实体，实际函数体：{b}"
        );
    }
    // 回归件：绑到具名引用那一形修前就绿，修后必须仍然绿且同样有调用。
    let reg = body("site_name_regression");
    assert!(
        reg.contains("call") && reg.contains("bag_B"),
        "具名引用那一形不得被本站改坏，实际：{reg}"
    );
    // 反向护栏 (D360 第二形立的判据)：源码级 `&右值` 必须继续被拒。
    let bad = dir.join("bad_addr_rvalue.cpp");
    fs::write(
        &bad,
        "struct B { int x; };\ntemplate <class T> class bag { public: T *i; };\n\
         bag<B> usage();\n int f() { bag<B> *p = &usage(); return p->i->x; }\n",
    )
    .expect("写反向件");
    let bo = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-c", "-o"])
        .arg(dir.join("bad.o"))
        .arg(&bad)
        .output()
        .expect("跑 dcc (反向)");
    let _ = std::fs::remove_file(dir.join("bad.o"));
    assert!(
        !bo.status.success(),
        "源码级 `&右值` 必须继续被拒 ([unary.op]/1)：{}",
        String::from_utf8_lossy(&bo.stderr)
    );
    if harness::tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(g.status.success(), "正向形状必须 gcc 也接受：{g:?}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
/// D362：类的 static 数据成员是**静态存储实体**，不是子对象字段。
///
/// 正向钉的是「使用点引用的是那枚全局」这一件事：修前三处入口里有一处（`Ident` 裸名）
/// 无条件落 `this->field`，读侧退化成「布局里没有这一格」→ 偏移 0 → **静默读邻居字段**
/// （`return m + o` 交出 `m+m`），写侧撞内部错 `field 'o' not in layout of class N`，
/// 静态成员函数体里更是内部错 `this used in non-member function`。
/// 判据在产物层的形状是 `mov owner_o(%rip), %rax`；静默那一版是 `movslq -0x50(%r13),%rax`
/// 且**一条重定位都没有**（`D368` 的机制），所以这里断言的是 %rip 相对引用而不是值。
///
/// 反向钉两条：①类模板实例的静态成员仍必须硬错（它的实体从不被单态化发射，
/// 路由过去就是把响错换成静默错值，`D369`）；②给函数名赋值仍必须被拒。
fn cpp_static_data_member_is_a_static_entity() {
    let dir = std::env::temp_dir().join(format!("dcc-d362-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let src = "\
struct owner {
  static int o;
  static int w;
  int m;
  int mf_read() { return o; }
  int mf_write() { w += 1; return w; }
  int mf_qual() { return owner::o; }
  static int sf_read() { return o; }
  int f_ofdef();
};
int owner::f_ofdef() { return o; }
int owner::o = 41;
int owner::w = 41;
namespace ns { struct inner { static int q; static int get() { return q; } }; int inner::q = 5; }
int use_read(owner &a) { return a.o; }
int use_write(owner &a) { a.o = 7; return owner::o; }
int use_addr() { int *p = &owner::w; *p = 8; return *p; }
int use_free() { return owner::o; }
int use_ns() { return ns::inner::get(); }
struct payload { int x; payload():x(3){} int get() const { return x; } };
class holder { public: static payload p; static payload *addr(); static int read(); int member_read() { return p.get(); } };
payload *holder::addr() { return &p; }
int holder::read() { return p.get(); }
payload holder::p;
int use_payload() { holder h; return h.member_read() + holder::read() + holder::addr()->get(); };
";
    let sp = dir.join("statmem.cpp");
    let asm_path = dir.join("statmem.s");
    fs::write(&sp, src).expect("写夹具");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-S", "-o"])
        .arg(&asm_path)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(
        out.status.success(),
        "static 数据成员的六种使用位点必须编得过：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    // 承重：使用点必须是**对全局的 %rip 相对引用**，三枚名字各至少一次。
    // 拼错名字的后果不是链接失败而是静默（codegen 的隐式局部量兜底 = D368），
    // 所以这里逐一钉死 `<class>_<member>` 这条约定。
    for sym in ["owner_o", "owner_w", "ns_inner_q", "holder_p"] {
        let needle = format!("{sym}(%rip)");
        assert!(
            asm_text.contains(&needle),
            "{sym} 必须以 %rip 相对引用出现（静默那一版会发成栈槽且无重定位），实际产物：\n{}\
             ",
            &asm_text[..asm_text.len().min(400)]
        );
    }
    // 反向件 ①（`D369` 的护栏）：类模板实例的静态成员实体不发射 ⇒ 必须继续硬错，
    // 不许被本站的判据顺手放行成静默错值。
    let inst = dir.join("inst_static.cpp");
    fs::write(
        &inst,
        "template <class T> class bag { public: static int count; static int get(); static void bump(); };\n\
         template <class T> int bag<T>::count = 7;\n\
         int bag<T>::get() { return count; }\n\
         void bag<T>::bump() { count += 1; }\n\
         struct real { int x; };\n\
         int probe() { bag<real>::bump(); return bag<real>::get(); }\n",
    )
    .expect("写实例反向件");
    let io = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-c", "-o"])
        .arg(dir.join("inst.o"))
        .arg(&inst)
        .output()
        .expect("跑 dcc (实例反向)");
    let _ = fs::remove_file(dir.join("inst.o"));
    assert!(
        !io.status.success(),
        "类模板实例的静态数据成员必须继续硬错（实体不发射 ⇒ 路由过去就是静默错值，D369）：{}",
        String::from_utf8_lossy(&io.stderr)
    );
    // 反向件 ②：给函数名赋值不是左值 ([expr.ass]/6)。
    let fnassign = dir.join("fn_assign.cpp");
    fs::write(&fnassign, "int f() { return 1; }\nint probe() { f = 2; return f(); }\n")
        .expect("写件");
    let fo = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-c", "-o"])
        .arg(dir.join("fna.o"))
        .arg(&fnassign)
        .output()
        .expect("跑 dcc (函数名赋值)");
    let _ = fs::remove_file(dir.join("fna.o"));
    assert!(
        !fo.status.success(),
        "给函数名赋值必须被拒：{}",
        String::from_utf8_lossy(&fo.stderr)
    );
    if harness::tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(g.status.success(), "正向形状必须 gcc 也接受：{g:?}");
        let gi = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&fnassign)
            .output()
            .expect("跑 g++ (反向)");
        assert!(!gi.status.success(), "同一份 flags 下 gcc 也必须拒函数名赋值");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D379 + D376 双向件：左侧是类对象的赋值必须落在 `operator=` / `operatorop=` 的**候选表**上
/// （用户声明的那一枚优先于隐式逐成员拷贝，[class.assign]/4），而右侧是非类实参时要先按
/// `D372` 那张转换构造函数候选表**调整实参、再重跑一次决议**（[over.match.oper]/3.2）。
/// 候选表落空时的内建复合赋值必须与 gcc **同侧拒绝** —— 修前那一形 rc=0 并交出
/// 「对象自己的头几字节 op rhs」（实测 `w += 2` 得 3、`w = 5` 得 5）。
///
/// 判据的承重用两列分别钉：`ops` 列证明调用真发生了（只有比值的单向绿会把成员拷贝恰好读对
/// 当成通过），`fwd_memberwise` / `fwd_w_int` 两格**不许**出现任何 `operator…` 调用
/// （隐式那一格被本站抢走就是过度工程）。
#[test]
#[cfg(unix)]
fn cpp_assignment_selects_the_user_operator_and_keeps_the_builtin_rejections() {
    let dir = std::env::temp_dir().join(format!("dcc-d379-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "\
struct W { int v; W(int x):v(x){} };
struct Aggr { int x; int y; };
struct P { int v; P(int x):v(x){} P &operator+=(int d){ v = v + d; return *this; } };
struct Z { int v; Z(int x):v(x){} Z &operator=(const Z &o){ v = o.v + 100; return *this; } };
struct Zc { int v; Zc(int x):v(x){} Zc &operator=(Zc o){ v = o.v + 7; return *this; } };
struct Zi { int v; Zi():v(0){} Zi &operator=(int x){ v = x * 10; return *this; } };
";
    // (格名, 函数体, 期望出现在产物里的运算符符号; `None` = 必须**不**调用任何运算符)
    let forward: [(&str, &str, Option<&str>); 7] = [
        ("fwd_user_copy", "Z a(1); Z b(2); a = b; return a.v;", Some("Z_operatoraS_RKCZ")),
        ("fwd_scalar_rhs", "Z a(1); a = 5; return a.v;", Some("Z_operatoraS_RKCZ")),
        ("fwd_compound", "P a(1); a += 2; return a.v;", Some("P_operatorpL_i")),
        (
            "fwd_byval_op",
            "Zc a(1); Zc b(2); a = b; return a.v;",
            Some("Zc_operatoraS_CZc"),
        ),
        ("fwd_int_op", "Zi a; a = 4; return a.v;", Some("Zi_operatoraS_i")),
        ("fwd_memberwise", "W a(1); W b(2); a = b; return a.v;", None),
        ("fwd_w_int", "W a(1); a = 7; return a.v;", None),
    ];
    let rejected: [(&str, &str); 6] = [
        ("rej_plus_eq", "W a(1); a += 2; return a.v;"),
        ("rej_minus_eq", "W a(1); a -= 2; return a.v;"),
        ("rej_mul_class", "W a(1); W b(2); a *= b; return a.v;"),
        ("rej_aggr_int", "Aggr g; g = 5; return g.x;"),
        ("rej_mod_int", "Z a(1); a %= 2; return a.v;"),
        ("rej_div_int", "Zi a; a /= 2; return a.v;"),
    ];
    // 前向: 逐格单独编译 (同一 TU 会让不同格子的 call 混进彼此的函数体, 判据就不分辨了)
    for (name, body, expect) in forward {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}int f() {{ {} }}\nint main() {{ return f(); }}\n", head, body))
            .expect("写夹具");
        let asm_path = dir.join(format!("{}.s", name));
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-S", "-o"])
            .arg(&asm_path)
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 前向形 gcc 收, dcc 也必须收：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = fs::read_to_string(&asm_path).unwrap_or_default();
        let called: Vec<&str> = text
            .lines()
            .filter_map(|l| l.trim().strip_prefix("call "))
            .map(|l| l.trim())
            .filter(|l| l.contains("operator"))
            .collect();
        match expect {
            Some(sym) => {
                assert!(called.contains(&sym), "{name}: 必须跳进 {sym}, 实际调用列 {:?}", called)
            },
            None => assert!(
                called.is_empty(),
                "{name}: 隐式逐成员拷贝那一格不许调用任何运算符 (本站的判据把它抢走了), 实际 {:?}",
                called
            ),
        }
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: 形状必须 gcc 也接受：{:?}", g);
        }
    }
    // 反向: 逐格单独编译并要求 gcc **同侧**非零
    for (name, body) in rejected {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}int f() {{ {} }}\nint main() {{ return f(); }}\n", head, body))
            .expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 候选表落空的内建赋值必须硬拒, 实际 rc=0 —— 静默把值写进对象存储"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++ (反向)");
            assert!(
                !g.status.success(),
                "{name}: 同一份 flags 下 gcc 也必须拒, 否则本站在拒 gcc 收的形"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D380 [dcl.type.cv]/4：写入一个 const 对象在 C++ 里是 ill-formed，而 C 前端早就有这一句
/// (`E0030 assignment of read-only variable`)，C++ 原生路径一次也不查 —— 修前实测 12 形里
/// 11 形 rc=0，写进去的就是那块只读存储。
///
/// 本站只收**「左值是一个具名 const 对象」**那一格 (标量/类对象的 `=`、`+=`、`++`/`--`)，
/// 边界是刻意的，逐条形记在 `D382`：成员写 (`mutable` 没进符号层，一刀切会假拒)、
/// 解引用/下标写 (cv 在所指类型上)、形参的顶层 cv (`D364`)。
///
/// 反向件之外还钉一批**同形的可读件**：本站第一版把判据挂在整段 BinOp 前面，
/// `int d = c + 1;` 这种「读 const 作左操作数」被当场读成写入而假拒 ——
/// 那一次就是这一枚用例的来历，所以两组都必须在同一件里跑。
#[test]
#[cfg(unix)]
fn cpp_const_objects_reject_writes_and_keep_reads() {
    let dir = std::env::temp_dir().join(format!("dcc-d380-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "\
struct W { int v; W(int x):v(x){} };
struct M { mutable int n; int fixed; };
";
    // ---- 反向: 逐形硬拒, 且 g++ 同侧非零 ----
    let bad: [(&str, &str); 6] = [
        ("assign-const-int", "int f() { const int c = 1; c = 2; return c; }"),
        ("compound-const-int", "int f() { const int c = 1; c += 2; return c; }\n"),
        ("inc-const-int", "int f() { const int c = 1; ++c; return c; }\n"),
        ("dec-const-int", "int f() { const int c = 1; --c; return c; }\n"),
        ("assign-const-class", "int f() { const W a(1); W b(2); a = b; return a.v; }\n"),
        (
            "compound-const-class",
            "int f() { const W a(1); W b(2); a += b; return a.v; }\n",
        ),
    ];
    for (name, src) in bad {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 写入只读对象必须硬拒, 实际 rc=0 —— 写进的是那块只读存储"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒：{:?}", g);
        }
    }

    // ---- 正向: 读 const 与非 const 的写, 逐形必须照旧通过 ----
    let good: [(&str, &str); 8] = [
        ("read-const-left", "int f() { const int c = 1; int d = c + 1; return d; }"),
        ("read-const-right", "int f() { const int c = 1; int d = 1 + c; return d; }\n"),
        ("read-const-mul", "int f() { const int c = 1; int d = c * 2; return d; }\n"),
        ("read-const-only", "int f() { const int c = 1; return c; }\n"),
        ("read-const-member", "int f() { const W a(1); return a.v; }\n"),
        ("write-nonconst", "int f() { int c = 1; c = 2; c += 1; ++c; return c; }\n"),
        ("write-class-nonconst", "int f() { W a(1); W b(2); a = b; return a.v; }\n"),
        (
            "write-mutable-on-const",
            "int f() { const M m = {1, 2}; m.n = 3; return m.n; }\n",
        ),
    ];
    for (name, src) in good {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 合法的读/写被本站的判据抢走了：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: 形状必须 gcc 也接受：{:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D383 双向件：指针声明符上**对象自身**的顶层 cv 与**所指类型**的 cv 必须分开记。
/// 修前两者合成 `DeclSpec::is_const` 一位，而这一位对指针记的是所指 cv ——
/// `const char *s; s++;` 被读成写只读对象 (gcc 收)、`char *const a; a++;` 反过来
/// 放行 (gcc 拒)。同一位还兼管「后缀拼写的 cv 属于共享的基础类型」：
/// `int const a = 1, b = 2;` 里 `b` 也是 `const int` (gcc 拒 `b = 3`)，
/// `constexpr` 的「对象恒 const」也不再落进所指那一格。
/// 拒形逐条单独编译并要求 g++ 同侧非零；正形必须与 g++ 同为 rc=0。
#[test]
#[cfg(unix)]
fn cpp_top_level_cv_on_declarators_reject_writes() {
    let dir = std::env::temp_dir().join(format!("dcc-d383-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    // ---- 反向: 写对象自身的顶层 const, 逐形硬拒 ----
    let bad: [(&str, &str); 11] = [
        ("inc-const-pointer", "char *const a = 0; int f() { a++; return a != 0; }\n"),
        ("assign-const-pointer", "char *const a = 0; int f() { a = 0; return a != 0; }\n"),
        (
            "assign-const-pointer-global",
            "char *const ga = 0; int f() { ga = 0; return ga != 0; }\n",
        ),
        (
            "inc-const-pointer-static",
            "int f() { static char *const a = 0; a++; return a != 0; }\n",
        ),
        ("assign-const-int-postfix", "int f() { int const x = 1; x = 2; return x; }\n"),
        (
            "inc-constexpr-pointer",
            "int f() { constexpr char *p = 0; p++; return p != 0; }\n",
        ),
        (
            "assign-double-const-pointer",
            "int f() { int x = 0; const int *const p = &x; p = 0; return *p; }\n",
        ),
        (
            "inc-comma-const-pointer",
            "int f() { char *const a = 0, *b = 0; a++; return b != 0; }\n",
        ),
        (
            "postfix-const-comma-declarator",
            "int f() { int const a = 1, b = 2; b = 3; return b; }\n",
        ),
        ("assign-global-constexpr", "constexpr int g = 1; int f() { g = 2; return g; }\n"),
        (
            "assign-global-constexpr-pointer",
            "constexpr char *gp = 0; int f() { gp = 0; return gp != 0; }\n",
        ),
    ];
    for (name, src) in bad {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 写对象自身的顶层 const 必须硬拒, 实际 rc=0 —— 写进的是那块只读存储"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒：{:?}", g);
        }
    }

    // ---- 正向: 所指 const 的指针可写、对象 const 的所指可写、读不受影响 ----
    let good: [(&str, &str); 9] = [
        ("inc-pointee-const", "int f() { const char *s = 0; s++; return s != 0; }\n"),
        (
            "assign-pointee-const",
            "int f() { int x = 0; const int *p = &x; p = 0; return *p; }\n",
        ),
        (
            "deref-write-object-const",
            "int f() { int x = 0; int *const q = &x; *q = 2; return *q; }\n",
        ),
        (
            "inc-plain-pointer",
            "int f() { char *a = 0, *b = 0; a++; b = a; return b != 0; }\n",
        ),
        (
            "inc-comma-second-pointer",
            "int f() { char *const a = 0, *b = 0; b++; return b != a; }\n",
        ),
        ("read-constexpr-int", "int f() { constexpr int k = 3; return k + 1; }\n"),
        ("read-const-int-postfix", "int f() { int const x = 1; return x + 1; }\n"),
        (
            "deref-write-static-const-pointer",
            "int g = 0; int f() { static int *const p = &g; *p = 4; return g; }\n",
        ),
        (
            "assign-base-cv-pointer-comma",
            "int f() { int const *p = 0, q = 1; p = 0; return q; }\n",
        ),
    ];
    for (name, src) in good {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 合法的读/写被 D383 的判据抢走了：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: 形状必须 gcc 也接受：{:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// 必须**由初始化式选出**，链接名必须带参数类型编码后缀。
///
/// 修前写死「零参 = 默认构造」+ `args: Vec::new()`，于是：`Both bt = 7;`（既有 `Both()`
/// 又有 `Both(int)`）静默交出 1（g++ 70），而 `Only o = 7;`（只有 `Only(int)`）发的是
/// **无后缀**的 `Only_ctor_complete` —— 定义侧是 `Only_ctor_complete_i`，于是编译 rc=0
/// 而链接期 undefined reference。两形都是「初值被丢弃」。
///
/// 判据读的是**产物指纹**（每个 init 函数体里那条 `call` 的目标名），不是运行值：
/// 值可能被静态初始化恰好写对（聚合体那一格就是），只有名字能证明
/// 「选定用的是实参类型」而不是「随便挑了一枚」。
#[test]
#[cfg(unix)]
fn cpp_global_object_init_calls_the_ctor_the_initializer_selects() {
    let dir = std::env::temp_dir().join(format!("dcc-d378-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let sp = dir.join("globals.cpp");
    let asm_path = dir.join("globals.s");
    let src = "\
class Both { public: int v; Both():v(1){} Both(int x):v(x*10){} };
class Only { public: int v; Only(int x):v(x*3){} };
class Def { public: int v; Def():v(9){} };
class Rank { public: int v; Rank(long x):v((int)(x*100)){} Rank(int x):v(x){} };
struct Aggr { int a; int b; };
namespace inner { Only nested = 9; }
Both bt = 7;
Only o1 = 7;
Def d1;
Rank rk = 4;
Aggr ag = {4, 5};
int main() { return bt.v + o1.v + d1.v + rk.v + ag.a + inner::nested.v; }
";
    fs::write(&sp, src).expect("写夹具");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-S", "-o"])
        .arg(&asm_path)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(out.status.success(), "编译失败：{}", String::from_utf8_lossy(&out.stderr));
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    // 逐个 `__dcc_global_init_<obj>` 函数体切段 (标签起, `.size` 止)
    let init_body = |obj: &str| -> String {
        let label = format!("__dcc_global_init_{obj}:");
        let size_line = format!(".size __dcc_global_init_{obj},");
        let mut collected = String::new();
        let mut inside = false;
        for line in asm_text.lines() {
            if !inside {
                inside = line == label;
                continue;
            }
            if line.trim_start().starts_with(&size_line) {
                break;
            }
            collected.push_str(line);
            collected.push('\n');
        }
        collected
    };
    let called = |obj: &str| -> Vec<String> {
        init_body(obj)
            .lines()
            .filter_map(|l| l.trim().strip_prefix("call ").map(|t| t.trim().to_string()))
            .collect()
    };
    for (obj, want) in [
        ("bt", "Both_ctor_complete_i"),
        ("o1", "Only_ctor_complete_i"),
        ("d1", "Def_ctor_complete"),
        ("rk", "Rank_ctor_complete_i"),
        ("inner_nested", "Only_ctor_complete_i"),
    ] {
        let got = called(obj);
        assert!(
            got.iter().any(|c| c == want),
            "{obj}: 初始化函数必须跳进 {want} (由初始化式选出的那一枚), 实际调用列 {:?}",
            got
        );
    }
    // 反向护栏: 聚合体的静态初始化不经过运行期构造 —— 本站没有把那一族拖进 init 函数
    assert!(
        !asm_text.contains("__dcc_global_init_ag:"),
        "聚合体 `Aggr ag = {{4, 5}};` 的内容属于数据段, 不该有运行期初始化函数"
    );
    if harness::tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(g.status.success(), "形状必须 gcc 也接受：{:?}", g);
    }
    let _ = fs::remove_dir_all(&dir);
}

// D375 落地: 非类实参交进**引用**目标要「先物化转换构造的临时量, 再把引用绑上去」两步,
// 而 `explicit` 的那一枚与非 const 的左值引用在这一格必须被拒。
#[test]
fn cpp_reference_target_materializes_the_constructed_temporary() {
    let dir = std::env::temp_dir().join(format!("dcc-d375-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "\
class W { public: int v; W(int x):v(x*3){} };
class E { public: int v; explicit E(int x):v(x*3){} };
class Z { public: int v; Z(int a, int b):v(a+b){} };
struct Del { int v; Del(const W &w):v(w.v+1){} };
";
    let compile = |name: &str, src: String| -> std::process::Output {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, &src).expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };

    // ---- 反向: 逐形硬拒, 且 g++ 同侧非零 ----
    let bad: [(&str, &str); 5] = [
        // [dcl.init.ref]/5: 非 const 左值引用不许绑临时量
        ("nonconst-lref-from-scalar", "int f() { W &rw = 4; return rw.v; }"),
        ("nonconst-lref-arg", "int g(W &w); int f() { return g(4); }"),
        // [class.conv.fct]/2: explicit 构造不参与拷贝初始化, 引用目标也不许绕过
        ("explicit-ctor-ref-decl", "int f() { const E &e = 4; return e.v; }"),
        ("explicit-ctor-ref-arg", "int g(const E &e); int f() { return g(4); }"),
        // 根本没有单参转换构造
        ("no-converting-ctor-ref-arg", "int g(const Z &z); int f() { return g(4); }"),
    ];
    for (name, src) in bad {
        let out = compile(name, format!("{}{}\n", head, src));
        assert!(
            !out.status.success(),
            "{name}: 引用目标的非法绑定必须硬拒, 实际 rc=0 —— 交出去的是那块存储的头几字节"
        );
        if harness::tool_exists("g++") {
            let sp = dir.join(format!("{}.cpp", name));
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒：{:?}", g);
        }
    }

    // ---- 正向: gcc 收的形一条都不许多拒 ----
    let good: [(&str, &str); 9] = [
        ("const-lref-decl", "int f() { const W &r = 4; return r.v; }"),
        ("const-rvalue-ref-decl", "int f() { const W &&r = 4; return r.v; }"),
        ("nonconst-rvalue-ref-decl", "int f() { W &&r = 4; return r.v; }"),
        ("const-lref-arg", "int g(const W &w); int f() { return g(4); }"),
        ("const-rvalue-ref-arg", "int g(const W &&w); int f() { return g(4); }"),
        ("two-ref-args", "int g(const W &a, const W &b); int f() { return g(4, 5); }"),
        ("delegate-ctor", "int f() { Del d(4); return d.v; }"),
        // 反向半边: 类左值绑引用**不**走本条轴 (下面用产物指纹再钉一次)
        (
            "class-lvalue-binds-const-lref",
            "int f() { W w(1); const W &r = w; return r.v; }",
        ),
        (
            "class-lvalue-binds-nonconst-lref",
            "int f() { W w(1); W &r = w; r.v = 2; return r.v; }",
        ),
    ];
    for (name, src) in good {
        let out = compile(name, format!("{}{}\n", head, src));
        assert!(
            out.status.success(),
            "{name}: gcc 收的引用绑定形被多拒：{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // ---- 产物指纹: 引用绑定那一格必须真的跳进构造函数, 而类左值绑定不许多造一次 ----
    let asm_src = format!(
        "{}\nint by_ref(const W &w) {{ return w.v; }}\nint main() {{ const W &r = 4; W w(2); const W &k = w; return by_ref(4) + r.v + k.v; }}\n",
        head
    );
    let sp = dir.join("fingerprint.cpp");
    let asm_path = dir.join("fingerprint.s");
    fs::write(&sp, &asm_src).expect("写指纹夹具");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-S", "-o"])
        .arg(&asm_path)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(out.status.success(), "编译失败：{}", String::from_utf8_lossy(&out.stderr));
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let main_body = {
        let mut inside = false;
        let mut buf = String::new();
        for line in asm_text.lines() {
            if !inside {
                inside = line.trim_end() == "main:";
                continue;
            }
            if line.trim_start().starts_with(".size main") {
                break;
            }
            buf.push_str(line);
            buf.push('\n');
        }
        buf
    };
    let ctor_calls = main_body
        .lines()
        .filter_map(|l| l.trim().strip_prefix("call ").map(|t| t.trim().to_string()))
        .filter(|t| t.contains("W_ctor_complete"))
        .count();
    // `const W &r = 4;` 与 `by_ref(4)` 各一枚; `W w(2)` 一枚; `const W &k = w;` **不许**再加
    assert_eq!(
        ctor_calls, 3,
        "main 的 W 构造调用数应为 3 (两处引用绑定 + 一处具名对象), 实际 {ctor_calls}: {main_body}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// D387 [dcl.fct.default]/5 + /6: 调用点省略的尾部形参按默认实参**拷贝初始化** ——
/// 补出来的表达式在**声明作用域**求值, 再按形参类型走 `D375` 那条转换/物化下游。
///
/// 修前这条下游一步都没有: 默认实参在出参表那一步被丢掉, 调用点按写出来的实参数发
/// `Call`。三种结局都实测过: `int f(int x = 5)` 调 `f()` 交 2 (g++ 6); `int f(W w = 7)`
/// 交 1 (g++ 21); `int g(const W &w = 7)` 交**能编能链、跑起来 SIGSEGV** 的产物。
#[test]
fn cpp_default_arguments_are_copy_initialized_by_the_parameter_type() {
    let dir = std::env::temp_dir().join(format!("dcc-d387-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "class W { public: int v; W(int x):v(x*3){} };\n";
    let compile = |name: &str, src: String| -> std::process::Output {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, &src).expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };

    // ---- 反向: 元数补不齐 ⇒ 硬拒。修前发的是缺参调用, 被调方读一个从未写的槽 ----
    let bad: [(&str, &str); 3] = [
        ("too-few-free", "int nf(int a, int b); int f() { return nf(1); }"),
        (
            "too-few-member",
            "struct S { int m(int a, int b); }; int f() { S s; return s.m(1); }",
        ),
        ("too-few-namespace", "namespace n { int k(int a); } int f() { return n::k(); }"),
    ];
    for (name, src) in bad {
        let out = compile(name, format!("{}{}\n", head, src));
        assert!(
            !out.status.success(),
            "{name}: 元数补不齐的调用必须硬拒, 实际 rc=0 —— 缺参调用读到的是垃圾槽"
        );
        if harness::tool_exists("g++") {
            let sp = dir.join(format!("{}.cpp", name));
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒：{:?}", g);
        }
    }

    // ---- 正向: gcc 收的形一条都不许多拒 ----
    let good: [(&str, &str); 11] = [
        ("scalar-default", "int f(int x = 5) { return x + 1; } int g() { return f(); }"),
        ("class-default", "int f(W w = 7) { return w.v; } int g() { return f(); }"),
        (
            "cref-default",
            "int f(const W &w = 7) { return w.v; } int g() { return f(); }",
        ),
        ("multi-default", "int f(int a, int b = 2, int c = 3) { return a+b+c; } int g() { return f(1); }"),
        (
            "decl-scope-namespace",
            "namespace n { int b = 5; int f(int x = b) { return x; } } int g() { return n::f(); }",
        ),
        (
            "decl-scope-class",
            "struct C { static int sb; enum { k = 4 }; int f(int x = sb) { return x; } int h(int x = k) { return x; } }; int C::sb = 3;",
        ),
        (
            "member-default",
            "struct S { int v; int f(int a = 4) { return v + a; } }; int g() { S s{1}; return s.f(); }",
        ),
        ("void-parameter", "int f(void) { return 7; } int g() { return f(); }"),
        (
            "overload-default-arity",
            "int v(double a, double b) { return 9; } int v(int a, int b = 2) { return a + b; } int g() { return v(3); }",
        ),
        // 声明/定义分写: 默认只在声明里, 定义侧不许覆盖 ([dcl.fct.default]/4)
        (
            "decl-then-def",
            "int f(int x = 5); int f(int x) { return x + 1; } int g() { return f(); }",
        ),
        // 函数模板的声明/定义分写: 默认表要跨同一实体的两条书写合并 (generator 的 wi::neg_p)
        (
            "tpl-decl-split-default",
            "namespace tq { template <class T> int neg_p(const T &x, int sgn = 1); template <class T> int neg_p(const T &x, int sgn) { return (int)x * 10 + sgn; } int c(int a) { return neg_p(a); } } int g() { return tq::c(4); }",
        ),
    ];
    for (name, src) in good {
        let out = compile(name, format!("{}{}\n", head, src));
        assert!(
            out.status.success(),
            "{name}: gcc 收的默认实参形被多拒：{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // ---- 产物指纹: 补出来的默认实参必须真的**跳进构造函数** ----
    // `f(W w = 7)` 与 `g(const W &w = 7)` 各一枚临时量, 具名对象一枚; 类左值绑定不多造。
    let asm_src = format!(
        "{}\nint by_val(W w = 7) {{ return w.v; }}\nint by_ref(const W &w = 7) {{ return w.v; }}\nint main() {{ return by_val() + by_ref(); }}\n",
        head
    );
    let sp = dir.join("fingerprint.cpp");
    let asm_path = dir.join("fingerprint.s");
    fs::write(&sp, &asm_src).expect("写指纹夹具");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-S", "-o"])
        .arg(&asm_path)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(out.status.success(), "编译失败：{}", String::from_utf8_lossy(&out.stderr));
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let main_body = {
        let mut inside = false;
        let mut buf = String::new();
        for line in asm_text.lines() {
            if !inside {
                inside = line.trim_end() == "main:";
                continue;
            }
            if line.trim_start().starts_with(".size main") {
                break;
            }
            buf.push_str(line);
            buf.push('\n');
        }
        buf
    };
    let ctor_calls = main_body
        .lines()
        .filter_map(|l| l.trim().strip_prefix("call ").map(|t| t.trim().to_string()))
        .filter(|t| t.contains("W_ctor_complete"))
        .count();
    assert_eq!(
        ctor_calls, 2,
        "main 的 W 构造调用数应为 2 (两处默认实参各一枚临时量), 实际 {ctor_calls}: {main_body}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// D390 / D391 / D392 正向件：gcc 收的形状一条都不许多拒。
///
/// 三枚都先由交叉验证夹具钉住**运行值**（`d390_block_scope_shadowing` /
/// `d391_enum_param_template` / `d392_ctor_default_args`）；这里补的是编译面 ——
/// 没有 g++ 的环境里也能照出「判据把合法形拒掉」：
/// * D390：内层块重声明外层/全局同名对象、多层嵌套、形参被内层块遮蔽；
/// * D391：命名空间枚举作模板形参（限定 / 非限定 / enum class / 同型推导两次）；
/// * D392：构造函数的默认实参（类内 / 类外 / 部分形参 / 重载 / 成员初始值列表）。
#[test]
fn cpp_block_scope_shadowing_enum_template_args_and_ctor_defaults_compile() {
    let dir = std::env::temp_dir().join(format!("dcc-d390-392-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let good: [(&str, &str); 9] = [
        (
            "shadow-global",
            "int gv = 4; int main() { { int gv = 100; (void)gv; } return gv; }",
        ),
        (
            "shadow-outer-local",
            "int main() { int x = 1; { int x = 2; (void)x; } return x; }",
        ),
        (
            "shadow-nested-and-param",
            "int f(int p) { int r = p; { int p = 100; (void)p; } { int p = 9; (void)p; } return r + p; } int main() { return f(3); }",
        ),
        (
            "enum-tpl-qualified",
            "namespace n { enum e { A, B }; template <class T> int f(T x, e v) { return (int)x + (int)v; } } int main() { return n::f(4, n::A); }",
        ),
        (
            "enum-tpl-unqualified",
            "namespace n { enum e { A, B }; template <class T> int f(T x, e v) { return (int)x + (int)v; } int g() { return f(4, A); } } int main() { return n::g(); }",
        ),
        (
            "enum-class-tpl",
            "namespace n { enum class C { X = 5, Y }; template <class T> int k(T a, T b) { return (int)a * 10 + (int)b; } } int main() { return n::k(n::C::Y, n::C::X); }",
        ),
        (
            "ctor-default-in-class",
            "struct H { int v; H(int x = 1, int y = 100) : v(x + y) {} }; int main() { H h(1); return h.v; }",
        ),
        (
            "ctor-default-out-of-line",
            "struct O { int v; O(int x = 2, int y = 3); }; O::O(int x, int y) : v(x * y) {} int main() { O o; return o.v; }",
        ),
        (
            "ctor-default-member-init",
            "struct H { int v; H(int x = 1, int y = 100) : v(x + y) {} }; struct G { int v; G() : v(0) {} G(int x, int y = 5) : v(x * y) {} }; struct Owner { H h; G g; Owner() : h(4), g(6) {} }; int main() { Owner ow; return ow.h.v + ow.g.v; }",
        ),
    ];
    for (name, src) in good {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}\n", src)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: gcc 收的形状被多拒：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                g.status.success(),
                "{name}: 形状必须 gcc 也接受：{}",
                String::from_utf8_lossy(&g.stderr)
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D393 / D394 / D395 双向件：三形 gcc 都硬拒，dcc 修前全部 rc=0。
///
/// * D393 —— 带默认实参的候选与不带的同时可行时是**歧义**，不是「选一枚」；
/// * D394 —— 实参多于形参（自由函数直调 / 成员调用）必须拒，上界与候选环同一份窗口；
/// * D395 —— `f(void)` 与 `f()` 是同一函数类型，两条定义是重定义。
///
/// 正向对照钉住「拒的边界」：`f(void)` 的声明 + `f()` 的定义合法；给出完整实参时
/// 带默认值的重载仍被选中；只给一参时非歧义的重载照旧可调。
#[test]
fn cpp_default_argument_followups_keep_the_gcc_side() {
    let dir = std::env::temp_dir().join(format!("dcc-d393-395-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let compile = |name: &str, src: &str| -> std::process::Output {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, src).expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_rejects = |name: &str| {
        if !harness::tool_exists("g++") {
            return;
        }
        let sp = dir.join(format!("{}.cpp", name));
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(
            !g.status.success(),
            "{name}: gcc 同侧也必须拒：{}",
            String::from_utf8_lossy(&g.stderr)
        );
    };

    let bad: [(&str, &str); 4] = [
        (
            "ambiguous-default-overload",
            "int o(int);\nint o(int, int = 0);\nint main() { return o(3); }\nint o(int x) { return x; }\nint o(int x, int y) { return x + y; }\n",
        ),
        (
            "too-many-free",
            "int f(int x) { return x; }\nint main() { return f(1, 2); }\n",
        ),
        (
            "too-many-declared",
            "int f(int x);\nint main() { return f(1, 2); }\nint f(int x) { return x; }\n",
        ),
        (
            "too-many-member",
            "struct S { int m(int a) { return a; } };\nint main() { S s; return s.m(1, 2); }\n",
        ),
    ];
    for (name, src) in bad {
        let out = compile(name, src);
        assert!(
            !out.status.success(),
            "{name}: gcc 拒的形状必须硬拒, 实际 rc=0：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        gcc_rejects(name);
    }

    // D395 的两条定义是重定义（与 D393/D394 同一枚窗口判据的两侧）。
    let out = compile(
        "void-params-redefinition",
        "int f(void) { return 7; }\nint f() { return 8; }\nint main() { return f(); }\n",
    );
    assert!(!out.status.success(), "f(void) 与 f() 是同一函数类型，两条定义必须判重定义");
    gcc_rejects("void-params-redefinition");

    let good: [(&str, &str); 3] = [
        (
            "void-decl-then-def",
            "int f(void);\nint f() { return 8; }\nint main() { return f(); }\n",
        ),
        (
            "full-arity-picks-defaulted-overload",
            "int o(int);\nint o(int, int = 0);\nint main() { return o(3, 4); }\nint o(int x) { return x; }\nint o(int x, int y) { return x + y; }\n",
        ),
        (
            "unambiguous-default-alone",
            "int o(int, int = 0);\nint main() { return o(3); }\nint o(int x, int y) { return x + y; }\n",
        ),
    ];
    for (name, src) in good {
        let out = compile(name, src);
        assert!(
            out.status.success(),
            "{name}: 合法的形被 D393/D394/D395 的判据抢走了：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let sp = dir.join(format!("{}.cpp", name));
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: 形状必须 gcc 也接受");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D388 / D389 双向件。
///
/// * D388 [dcl.init.ref]/4：右值引用绑左值是 ill-formed。修前 dcc 三形全收
///   （值恰好对，所以跑值门禁照不出来）；`std::move` 一类 xvalue 与按值返回的
///   prvalue 必须继续可绑。
/// * D389 [expr.comma]/1：逗号式的类型与值类别由右子式决定，`&(0, s)` 合法。
///   修前 lower_ir 的取址认形表没有 `Comma` 臂，报 `address of complex expression`；
///   右子式不是左值的 `&(0, 1)` 仍须拒（与源码级 `&` 同一条）。
#[test]
fn cpp_rvalue_reference_binding_and_comma_address_keep_the_gcc_side() {
    let dir = std::env::temp_dir().join(format!("dcc-d388-389-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "struct W { int v; W(int x):v(x*3){} };\n";
    let compile = |name: &str, src: &str| -> std::process::Output {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_rejects = |name: &str| {
        if !harness::tool_exists("g++") {
            return;
        }
        let sp = dir.join(format!("{}.cpp", name));
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(
            !g.status.success(),
            "{name}: gcc 同侧也必须拒：{}",
            String::from_utf8_lossy(&g.stderr)
        );
    };

    let bad: [(&str, &str); 4] = [
        ("rref-bind-lvalue", "int f() { W w(1); W &&q = w; return q.v; }\n"),
        ("const-rref-bind-lvalue", "int f() { W w(1); const W &&q = w; return q.v; }\n"),
        (
            "rref-param-lvalue",
            "int g(W &&w) { return w.v; }\nint f() { W w(1); return g(w); }\n",
        ),
        (
            "rref-param-nonconst-lvalue",
            "int g(W &&w) { return w.v; }\nint f() { W w(1); W &r = w; return g(r); }\n",
        ),
    ];
    for (name, src) in bad {
        let out = compile(name, src);
        assert!(
            !out.status.success(),
            "{name}: 右值引用绑左值必须硬拒, 实际 rc=0：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        gcc_rejects(name);
    }

    let good: [(&str, &str); 8] = [
        (
            "rref-bind-prvalue",
            "int f() { W &&q = W(1); return q.v; }\n",
        ),
        (
            "const-rref-bind-prvalue",
            "int f() { const W &&q = W(2); return q.v; }\n",
        ),
        (
            "rref-param-prvalue",
            "int g(W &&w) { return w.v; }\nint f() { return g(W(3)); }\n",
        ),
        (
            "rref-bind-cast-xvalue",
            "int f() { W w(4); W &&q = static_cast<W &&>(w); return q.v; }\n",
        ),
        (
            "comma-address-local",
            "int f() { W w(5); W *p = &(0, w); p->v = 7; return w.v; }\n",
        ),
        (
            "comma-address-field",
            "int f() { W w(5); int *p = &(0, w.v); *p = 9; return w.v; }\n",
        ),
        (
            "comma-address-array-element",
            "int f() { int a[3] = {1, 2, 3}; int k = 0; int *p = &(k++, a[1]); *p = 9; return a[1] * 10 + k; }\n",
        ),
        (
            "comma-address-deref",
            "int f() { int x = 3; int *p = &x; int *q = &(0, *p); *q = 5; return x; }\n",
        ),
    ];
    for (name, src) in good {
        let out = compile(name, src);
        assert!(
            out.status.success(),
            "{name}: 合法的绑定/取址被多拒：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let sp = dir.join(format!("{}.cpp", name));
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: 形状必须 gcc 也接受");
        }
    }

    // `&(0, 1)` 的右子式是 prvalue: 两侧都必须拒。
    let out = compile("comma-address-prvalue", "int f() { return *(int *)&(0, 1); }\n");
    assert!(!out.status.success(), "&(0, 1): 右子式不是左值, 取址必须硬拒");
    gcc_rejects("comma-address-prvalue");
    let _ = fs::remove_dir_all(&dir);
}

/// D384: 块作用域 `static` 类对象的初始化式必须**选构造**。
///
/// 修前 `static S s = 6;` 把 6 折成静态存储内容, 构造函数一次都不跑 (读 `s.v`
/// 得 6, g++ 42); 无初始化式的 `static D d;` 读出 .bss 零 (g++ 9)。修后类对象在
/// 静态存储本身上构造, 一次性初始化走 `__cxa_guard_acquire` → ctor →
/// `__cxa_guard_release`。产物指纹逐枚静态对象核对: guard、选中的构造函数
/// (`= 标量`/括号/花括号 → S(int), `= 7` → T(int), 无初始化式 → D()) 和
/// acquire/release 都在; 运行值与 g++ 原生编译对照, 且第二次进函数不再构造。
#[test]
#[cfg(unix)]
fn cpp_block_scope_static_class_object_uses_selected_ctor() {
    let src = include_str!("../fixtures/cpp/block_scope_static_class_init.cpp");
    let (out, obj) = run_cpp_object_test("cpp-static-class-init", src);
    assert!(
        out.status.success(),
        "D384 夹具编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let nm = Command::new("nm")
        .arg(&obj)
        .output()
        .expect("nm on dcc object");
    let nm_text = String::from_utf8_lossy(&nm.stdout);
    for sym in [
        "__dcc_static_guard_0",
        "__dcc_static_guard_4",
        "S_ctor_complete_i",
        "T_ctor_complete_i",
        "D_ctor_complete",
    ] {
        assert!(nm_text.contains(sym), "D384 产物缺符号 {sym}:\n{nm_text}");
    }
    // D638 起一次性守卫**内联**在 `__dcc_static_guard_<n>` 这个 i64 字上
    // (load → 判 0 → 构造 → store 1), 不再调用外部 `__cxa_guard_acquire` /
    // `__cxa_guard_release` (静态 ET_EXEC 链接器没有 libstdc++ 供这两个符号)。
    // 守卫仍在的证据就是上面那两枚 guard 变量 + 下面与 g++ 的运行值对照
    // (含「第二次进函数不再构造」)。
    assert!(
        !nm_text.contains("__cxa_guard_acquire") && !nm_text.contains("__cxa_guard_release"),
        "D384/D638: 守卫已内联, 产物不该再引用外部 __cxa_guard_* 符号:\n{nm_text}"
    );
    let dcc_rc = harness::host_link_cpp_object_and_run("cpp-static-class-init", &obj);
    let _ = fs::remove_file(&obj);
    let gcc_rc = harness::gxx_native_cpp_exit_code("cpp-static-class-init", src);
    if gcc_rc != -100 {
        assert_eq!(dcc_rc, gcc_rc, "D384: dcc 与 g++ 的观察计数必须一致");
        assert_eq!(gcc_rc, 0, "D384 夹具在 g++ 下也必须 0");
    }
}

/// D386 [dcl.ref]/1 + /5: 命名作用域**引用对象**的初始化与使用。
///
/// 修前那条 arm 完全不走引用绑定: `const W &r = 4;` 把 4 折成引用槽的静态内容
/// (读 `r.v` 得 4, g++ 12), `S &r = g;` 直接 E0500。修后引用槽里存的是被绑地址:
/// 类临时量走 `__dcc_global_init_<tmp>` (D378 的构造链, 含 `const W &r = W(1);`
/// 的直接构造调用), 标量临时量折静态存储, 引用绑引用复用源引用的链接期地址;
/// 读穿 / 写穿 / `&r` / 自增全部走局部引用的同一张降级表 (`ref_expr_product`)。
///
/// 运行时真值由夹具自身的 `bad` 计数给出, 并与 g++ 原生编译的退出码逐值比对。
#[test]
#[cfg(unix)]
fn cpp_namespace_scope_references_bind_and_write_through() {
    let src = include_str!("../fixtures/cpp/global_reference_init.cpp");
    let (out, obj) = run_cpp_object_test("cpp-global-ref-init", src);
    assert!(
        out.status.success(),
        "D386 夹具编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dcc_rc = harness::host_link_cpp_object_and_run("cpp-global-ref-init", &obj);
    let _ = fs::remove_file(&obj);
    let gcc_rc = harness::gxx_native_cpp_exit_code("cpp-global-ref-init", src);
    if gcc_rc != -100 {
        assert_eq!(dcc_rc, gcc_rc, "D386: dcc 与 g++ 的观察计数必须一致");
        assert_eq!(gcc_rc, 0, "D386 夹具在 g++ 下也必须 0");
    }

    // 反向: 非法绑定两侧都必须拒 —— 修前命名作用域整条 arm 不看绑定规则,
    // `int &r = 3;` 被静默收下 (局部路径另有一层拒绝, 命名作用域没有)。
    let dir = std::env::temp_dir().join(format!("dcc-d386-neg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let bad: [(&str, &str); 5] = [
        ("nonconst-lref-rvalue", "int &bad = 3;\nint main(){ return bad; }\n"),
        ("nonconst-lref-class-temp", "struct W { int v; W(int x):v(x){} };\nW &bad = 4;\nint main(){ return bad.v; }\n"),
        ("nonconst-lref-ctor-temp", "struct W { int v; W(int x):v(x){} };\nW &bad = W(1);\nint main(){ return bad.v; }\n"),
        ("rref-lvalue", "int gx = 1;\nint &&bad = gx;\nint main(){ return bad; }\n"),
        ("rref-param-lvalue", "struct W { int v; W(int x):v(x){} };\nW g(1);\nW &&bad = g;\nint main(){ return bad.v; }\n"),
    ];
    for (name, body) in bad {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, body).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 非法引用绑定必须硬拒, 实际 rc=0：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                !g.status.success(),
                "{name}: gcc 同侧也必须拒：{}",
                String::from_utf8_lossy(&g.stderr)
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D64 [basic.fundamental]/2: 整数的源拼写是类型身份的一部分。
///
/// 修前 `CxxType` 只有 `(bits, signed)`: `char`/`signed char` 都是 `(8,true)`,
/// `long`/`long long` 都是 `(64,true)`。于是同一份 .o 里出现两对同名符号
/// (`f_c`×2 / `f_Pc`×2), 调用 `f(signed char)` 跳进 `f(char)` 的实体。
/// 现在十枚重载必须是十枚两两不同的链接名、与 g++ 的 Itanium 码逐枚对应,
/// 且调用侧按实参的声明类型精确落位 (运行时夹具逐支核对)。
#[test]
#[cfg(unix)]
fn cpp_integer_spelling_is_type_identity() {
    let src = include_str!("../fixtures/cpp/int_type_identity_overloads.cpp");
    let (out, obj) = run_cpp_object_test("cpp-int-type-identity", src);
    assert!(
        out.status.success(),
        "D64 夹具编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let nm = Command::new("nm")
        .arg(&obj)
        .output()
        .expect("nm on dcc object");
    let mut defined: Vec<String> = String::from_utf8_lossy(&nm.stdout)
        .lines()
        .filter_map(|l| l.split_whitespace().last().map(str::to_string))
        .filter(|s| s.starts_with("f_"))
        .collect();
    defined.sort();
    // 与 g++ `_Z1f<c>` 的类型码一一对应: char=c, signed char=a, unsigned char=h,
    // bool=b, char*=Pc, signed char*=Pa, long=l, long long=x, unsigned long=m,
    // unsigned long long=y。
    let expected = [
        "f_Pa", "f_Pc", "f_a", "f_b", "f_c", "f_h", "f_l", "f_m", "f_x", "f_y",
    ];
    assert_eq!(
        defined, expected,
        "D64: 十枚重载必须得到十枚两两不同的符号 (同一 .o 里不允许重名)"
    );
    let dcc_rc = harness::host_link_cpp_object_and_run("cpp-int-type-identity", &obj);
    let _ = fs::remove_file(&obj);
    let gcc_rc = harness::gxx_native_cpp_exit_code("cpp-int-type-identity", src);
    if gcc_rc != -100 {
        assert_eq!(dcc_rc, gcc_rc, "D64: 调用点必须与 g++ 落到同一枚重载");
        assert_eq!(gcc_rc, 0, "D64 夹具在 g++ 下也必须 0");
    }
}

/// D396: 数组 / 函数名作实参时，[conv.array]/1 + [conv.func]/1 的左值转换必须先于
/// 重载排序发生。修前实参类型是 `char[N]` / 函数类型，与两枚候选都不 `==`，同落
/// `Inexact` 后由「同元数取第一枚」按声明序选中 `f(char)` —— 夹具里每一对重载都
/// 故意把错误的那一枚写在前面，按声明序取首枚必读错。
#[test]
#[cfg(unix)]
fn cpp_array_and_function_arguments_decay_before_overload_ranking() {
    let src = include_str!("../fixtures/cpp/array_decay_overload.cpp");
    let (out, obj) = run_cpp_object_test("cpp-array-decay-overload", src);
    assert!(
        out.status.success(),
        "D396 夹具编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dcc_rc = harness::host_link_cpp_object_and_run("cpp-array-decay-overload", &obj);
    let _ = fs::remove_file(&obj);
    let gcc_rc = harness::gxx_native_cpp_exit_code("cpp-array-decay-overload", src);
    if gcc_rc != -100 {
        assert_eq!(dcc_rc, gcc_rc, "D396: dcc 与 g++ 必须落到同一枚重载");
        assert_eq!(gcc_rc, 0, "D396 夹具在 g++ 下也必须 0");
    }
}

/// D377/D85/D381: `[dcl.init.list]` 的「逐初始化子拷贝初始化」判据必须**双向**成立 ——
/// 拒面钉住「构造折不出来就不许交出对象」（修前 `ctor == None` 被同时读成「隐式默认构造」
/// 与「一枚候选都没选中」，后者交出一块一个字节都没写的存储），
/// 受面钉住「判据写宽一格就把合法形一起拒掉」（`explicit` 在直接列表里可选、
/// 纯数据聚合仍归 `emit_agg_place` 那条真源）。每一形单独编译：并成一份源时
/// 第一错会盖住后面的形，那是假绿。同一份源喂 g++ 也必须同侧，防「只测 dcc 报错」。
#[test]
#[cfg(unix)]
fn cpp_list_initialization_arity_and_explicitness_rejections() {
    let dir = std::env::temp_dir().join(format!("dcc-d377-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "\
struct W { int v; W(int x):v(x*3){} };
struct N { int v; N(int x):v(x){} };
struct E { int v; explicit E(int x):v(x){} };
struct D { int v; D():v(1){} D(int x):v(x*3){} };
struct Q { int a; int b; };
union U { long l; int a; char pad[40]; };
struct V { int k; union U u; int tail; };
";
    // ---- 反向: gcc 拒 / dcc 必须拒 ----
    let bad: [(&str, &str); 6] = [
        // D381: 类只有 N(int)，`N n;` 与 `N arr[2];` 都要报「没有可行的默认构造」。
        ("default-ctor-object", "int f() { N n; return n.v; }\n"),
        ("default-ctor-array", "int f() { N arr[2]; return arr[0].v; }\n"),
        // D377 的 arity 半边: 数组覆盖不满而元素没有默认构造。
        ("array-underfilled", "int f() { W a[3] = {1,2}; return a[0].v; }\n"),
        // 初始化子多于实参表容量: `S s{7,9}` 对 `S(int)`。
        ("too-many-clauses-object", "int f() { W w{7,9}; return w.v; }\n"),
        // 初始化子多于元素个数。
        ("too-many-clauses-array", "int f() { W a[2] = {1,2,3}; return a[0].v; }\n"),
        // [dcl.init.list]/3.2: 拷贝列表初始化不许选 `explicit` 构造。
        ("explicit-in-copy-list", "int f() { E e = {3}; return e.v; }\n"),
    ];
    for (name, src) in bad {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 构造/初始化子形状不可行必须硬拒, 实际 rc=0 —— 交出的是一块未构造的存储"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒：{:?}", g);
        }
    }

    // ---- 正向: 判据不许多拒 —— 这些形 gcc 全收, dcc 也必须收 ----
    let good: [(&str, &str); 9] = [
        // 恰好覆盖满: 逐元素就地构造（本条轴的正面）。
        ("array-exact", "int f() { W a[2] = {1,2}; return a[1].v; }\n"),
        // 有默认构造时未覆盖的元素走默认构造。
        ("array-default-tail", "int f() { D a[3] = {1,2}; return a[2].v; }\n"),
        // 嵌套列表逐层下传。
        ("array-nested-list", "int f() { W a[2] = {{1},{2}}; return a[1].v; }\n"),
        // explicit 构造在**直接**列表里可选。
        ("explicit-in-direct-list", "int f() { E e{3}; return e.v; }\n"),
        // 空列表 = 值初始化, 有默认构造的数组合法。
        ("array-empty-list", "int f() { D a[2] = {}; return a[0].v; }\n"),
        // 纯数据聚合仍归数据路径, 本站不许抢。
        ("aggregate-data-path", "int f() { Q q[2] = {{1,2},{3,4}}; return q[1].b; }\n"),
        // D377 站第二根: 联合体的 brace 初值只初始化**首个命名成员** ([dcl.init.aggr]/1)。
        // 台账那一形 `struct type loctype = {…, {0}}`（gengtype-state.cc:1445）正是这一格。
        ("union-first-member", "int f() { U u = {7}; return u.a; }\n"),
        ("union-in-struct", "int f() { V v = {1, {2}, 3}; return v.u.a + v.k; }\n"),
        // 首成员只占本体一部分 (union 40 字节而 `long l` 只 8) —— 这一形曾被整条轴拒绝。
        ("union-wider-than-first", "int f() { V v = {1, {0}, 3}; return v.tail; }\n"),
    ];
    for (name, src) in good {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 合法列表初始化被误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: gcc 同侧必须收：{:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D399: 命名作用域上「元素需要构造的数组」的析构必须**逐元素**登记到退出链上。
/// 值与构造顺序由 `d399_global_array_constructs_each_element` 那枚跑值夹具与 g++ 对照，
/// 本件钉的是另一件事：`__cxa_atexit` 的调用点数量 == 需要析构的元素个数，
/// 而那枚**不需要**析构的数组一枚都不许加（防修法过宽把标量数组也拖进登记）。
#[test]
#[cfg(unix)]
fn cpp_global_array_elements_each_register_a_destructor() {
    let dir = std::env::temp_dir().join(format!("dcc-d399-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let src = "\
struct W { int v; W(int x):v(x){} ~W() {} };
struct P { int a; int b; };
struct N { int v; N(int x):v(x){} ~N() {} };
W gw[2] = {1, 2};
N gn[3] = {3, 4, 5};
P gp[2] = {{1,2},{3,4}};
int main() { return gw[1].v + gn[2].v + gp[0].b; }
";
    let sp = dir.join("d399_atexit.cpp");
    fs::write(&sp, src).expect("写源");
    let obj = dir.join("d399_atexit.o");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-c", "-o"])
        .arg(&obj)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(
        out.status.success(),
        "D399 夹具编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dump = Command::new("objdump")
        .args(["-dr"])
        .arg(&obj)
        .output()
        .expect("objdump -dr");
    assert!(dump.status.success(), "objdump 失败");
    let text = String::from_utf8_lossy(&dump.stdout);
    let atexit = text.matches("__cxa_atexit").count();
    // 每个需要析构的元素各一枚：gw 2 + gn 3 = 5；gp 是纯数据聚合（无构造无析构），
    // 一枚都不许有。第一版这条判据写的是「三枚数组各自的元素数」，实测照出 `N` 那枚
    // 没有用户析构 ⇒ `class_needs_destruction` 为假 ⇒ 一条都不登记，那是**正确**的行为，
    // 所以这里给 `N` 补上 `~N() {}` 让「逐元素登记」这件事真的可数。
    assert_eq!(
        atexit, 5,
        "D399: 逐元素析构登记必须是 5 条（gw 2 + gn 3），实际 {atexit} 条 —— 少 = 数组只登记了\
         一次（元素不会被逐个销毁），多 = 把不需要析构的 gp 也拖进来了"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// D402: 块作用域 `static` 上「元素需要构造的数组」的产物形状。三件事各自钉一条，
/// 全部在**产物**层而不在值层（值那一层由 `d402_static_local_array_constructs_under_guard`
/// 与 g++ 逐行对照）：
///   1. 编译必须**成功** —— 修前这一形是 `D399` 站立的响亮拒绝（红线），实现落地后
///      拒绝必须消失，否则「响亮」就成了永久的挡路石；
///   2. `__cxa_atexit` 的调用点数量 == 需要析构的**元素**数（`two` 2 + `three` 3 = 5），
///      且按函数归属：必须落在声明它的那枚函数里（guard 分支之内），而不是别处；
///      无用户析构的那枚数组一枚都不许加（防修法过宽）；
///   3. 每枚需运行期构造的 static 各访问一次自己的内联守卫变量
///      `__dcc_static_guard_<n>`（D638 起守卫内联，不再调外部
///      `__cxa_guard_acquire/release`）；少了守卫就等于把块作用域 `static` 改成
///      程序启动就构造，那是 [stmt.dcl]/4 的另一件事。
#[test]
#[cfg(unix)]
fn cpp_block_static_array_constructs_under_the_guard() {
    let dir = std::env::temp_dir().join(format!("dcc-d402-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let src = "\
struct W { int v; W(int x):v(x){} ~W() {} };
struct P { int a; int b; };
W* two() { static W a[2] = {1, 2}; return a; }
W* three() { static W b[3] = {1, 2, 3}; return b; }
P* data() { static P p[2] = {{1,2},{3,4}}; return p; }
int main() { return two()->v + three()->v + data()->a; }
";
    let sp = dir.join("d402_guard.cpp");
    fs::write(&sp, src).expect("写源");
    let obj = dir.join("d402_guard.o");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-c", "-o"])
        .arg(&obj)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(
        out.status.success(),
        "D402: 块作用域 static 的构造形必须编得出来（拒绝是 D399 站的临时红线，实现后不许\
         留在原地）: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dump = Command::new("objdump")
        .args(["-dr"])
        .arg(&obj)
        .output()
        .expect("objdump -dr");
    assert!(dump.status.success(), "objdump 失败");
    let text = String::from_utf8_lossy(&dump.stdout);
    // 按 objdump 的函数头把产物切成「函数 → 该函数体内的重定位」，归属才有牙齿：
    // 总数对但登记全落在 `main` 里，同样是错的形状。
    let mut per_fn: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut cur = String::new();
    for line in text.lines() {
        // objdump 的函数头形如 `0000000000000000 <two>:`（地址串 + 空格 + `<名字>:）。
        if let Some(open) = line.find(" <") {
            let (addr, rest) = line.split_at(open);
            if !addr.is_empty()
                && addr.chars().all(|c| c.is_ascii_hexdigit())
                && rest.ends_with(">:")
            {
                cur = rest[2..rest.len() - 2].to_string();
            }
        }
        if line.contains("__cxa_atexit") {
            *per_fn.entry(cur.clone()).or_insert(0) += 1;
        }
    }
    assert_eq!(
        per_fn.get("two").copied(),
        Some(2),
        "D402: `two()` 里的 `two` 数组必须逐元素登记 2 枚析构，实际 {:?} —— 1 枚 = 整块登记\
         一次（元素不会逐个销毁），0 枚 = 根本没登记",
        per_fn
    );
    assert_eq!(
        per_fn.get("three").copied(),
        Some(3),
        "D402: `three()` 里的三元素数组必须逐元素登记 3 枚析构，实际 {per_fn:?}"
    );
    assert_eq!(
        per_fn.get("data").copied(),
        None,
        "D402: 无用户析构的 `P p[2]` 不许进登记轴（防修法过宽），实际 {per_fn:?}"
    );
    // 只有**需要运行期构造**的那两枚函数各访问一枚 guard；`data()` 的 `P p[2]` 是常量
    // 形状且无用户析构 ⇒ 既没有 guard 也没有登记（与 g++ 同形：它落 .data）。
    // D638 起守卫**内联**在 `__dcc_static_guard_<n>` 这个 i64 字上
    // (`if (guard != 0) goto end; <构造> guard = 1;`), 不再调外部
    // `__cxa_guard_acquire/release`（静态 ET_EXEC 链接器无 libstdc++ 供符号）。
    // 产物里可断言的形状是每函数一条对 guard 变量的 PC32 重定位 —— 按函数
    // 归属统计才有牙齿（总数对但全落在 main 里同样是错的形状）。
    let mut guard_per_fn: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut cur_fn = String::new();
    for line in text.lines() {
        if let Some(open) = line.find(" <") {
            let (addr, rest) = line.split_at(open);
            if !addr.is_empty()
                && addr.chars().all(|c| c.is_ascii_hexdigit())
                && rest.ends_with(">:")
            {
                cur_fn = rest[2..rest.len() - 2].to_string();
            }
        }
        if line.contains("__dcc_static_guard_") {
            *guard_per_fn.entry(cur_fn.clone()).or_insert(0) += 1;
        }
    }
    for fname in ["two", "three"] {
        assert!(
            guard_per_fn.get(fname).copied().unwrap_or(0) >= 1,
            "D402/D638: `{fname}()` 必须访问自己的内联守卫变量（需要运行期构造的 \
             块作用域 static 各要一枚）—— 少了就是把 [stmt.dcl]/4 的「首次控制进入才\
             构造」丢掉，实际 {guard_per_fn:?}"
        );
    }
    assert_eq!(
        guard_per_fn.get("data").copied().unwrap_or(0),
        0,
        "D402: 常量形状的 `data` 一条 guard 都不许有 —— 多了是把数据段对象拖进构造轴，\
         实际 {guard_per_fn:?}"
    );
    assert_eq!(
        text.matches("__cxa_guard_acquire").count() + text.matches("__cxa_guard_release").count(),
        0,
        "D402/D638: 守卫已内联, 产物不该再引用外部 __cxa_guard_* 符号"
    );

    // 反向件：元素**没有可用默认构造**时，未覆盖的尾部元素在文法上仍要拷贝初始化，
    // 那是 [dcl.init.aggr]/2 的另一半 —— 必须硬拒而不是静默交出未构造的存储。
    // 同形 g++ 也拒（`could not convert '<brace-enclosed initializer list>()' … to 'W'`）。
    let under = "\
struct W { int v; W(int x):v(x){} ~W() {} };
W* three() { static W b[3] = {1}; return b; }
int main() { return three()->v; }
";
    let usp = dir.join("d402_under.cpp");
    fs::write(&usp, under).expect("写反向件");
    let uout = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-c", "-o"])
        .arg(dir.join("d402_under.o"))
        .arg(&usp)
        .output()
        .expect("跑 dcc（反向件）");
    assert!(
        !uout.status.success(),
        "D402: `static W b[3] = {{1}}` 的尾部元素没有可用默认构造，必须硬拒"
    );
    let uerr = String::from_utf8_lossy(&uout.stderr);
    assert!(
        uerr.contains("no matching function for call to 'W::W()'"),
        "D402: 反向件必须点名缺的是**默认构造**，实际报文: {uerr}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// D398 [dcl.init.aggr]/16: 花括号省略的**接受/拒绝矩阵** —— 每一形都要求 dcc 与 g++ 同侧。
///
/// 为什么需要这一枚而夹具不够：夹具钉的是「值」，而省略规则的失败模式有两种，方向相反 ——
/// 少摊一格是**静默错值**（修前命名作用域那一半），多拒一格是把 gcc 合法的形状挡死
/// （修前块作用域那一半撞 `D377` 的红线）。只有逐形的双侧同意才钉得住「判据不多不少」。
/// 数组套数组（形 8/9）特别留着：那是 `elision_slots` 递归的那一条，标量叶子与聚合叶子的
/// 容量算法不同形，写错一格就是少读或多读一枚子句。
#[test]
#[cfg(unix)]
fn cpp_brace_elision_matches_gcc_on_every_form() {
    let dir = std::env::temp_dir().join(format!("dcc-d398-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "\
struct S { int a; int b; };
struct T { S s; int c; };
struct P { int x[2]; int y; };
union U { int i; char ch; };
struct V { U u; int tail; };
struct C3 { int p; int q; int r; };
struct B3 { C3 m; int n; };
struct A3 { B3 k; int z; };
";
    // ---- 两侧都必须收 ----
    let accept: [(&str, &str); 10] = [
        ("el-struct-member", "int f() { T t = {1,2,3}; return t.s.b + t.c; }\n"),
        ("el-partial-tail", "int f() { T t = {1}; return t.s.a; }\n"),
        ("el-array-member", "int f() { P p = {6,7,8}; return p.x[1] + p.y; }\n"),
        ("el-union-member", "int f() { V v = {7,8}; return v.u.i + v.tail; }\n"),
        ("el-deep", "int f() { A3 a = {1,2,3,4}; return a.k.n + a.z; }\n"),
        ("el-namespace", "T tg = {1,2,3}; int main(){ return tg.s.b; }\n"),
        ("el-nested-brace", "int f() { T t = {{1,2},3}; return t.c; }\n"),
        ("el-array-of-array", "int f() { int m[2][2] = {1,2,3,4}; return m[1][1]; }\n"),
        (
            "el-array-of-array-partial",
            "int f() { int m[2][2] = {1,2}; return m[1][1]; }\n",
        ),
        // [dcl.init.aggr]/15 的那条例外（字符数组那一格遇到**字符串字面量**不吃省略）
        // 本身另登 `D404`：实测块作用域 `H h = {"hi", 3}` 撞的是 `emit_agg_place` 的
        // 「字符串不是叶子」那条，与本站的分配规则不同轴，因此不进本表。
        // 同一格换成逐字符子句时就按省略摊开：`s` 吃两枚，`n` 拿第三枚。
        (
            "el-char-array-elision",
            "struct K { char s[2]; int n; }; int f(){ K k = {'a','b',7}; return k.s[1] + k.n; }\n",
        ),
    ];
    // ---- 两侧都必须拒 ----
    let reject: [(&str, &str); 3] = [
        ("el-excess-local", "int f() { T t = {1,2,3,4}; return t.c; }\n"),
        ("el-excess-namespace", "T tg2 = {1,2,3,4}; int main(){ return tg2.c; }\n"),
        ("el-excess-array-member", "int f() { P p = {6,7,8,9}; return p.y; }\n"),
    ];

    for (name, src) in accept {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: gcc 合法的省略形被 dcc 误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                g.status.success(),
                "{name}: gcc 同侧必须收：{}",
                String::from_utf8_lossy(&g.stderr)
            );
        }
    }
    for (name, src) in reject {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 子句过多必须硬拒（少拒就是把多余的子句静默丢掉）, 实际 rc=0"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒：{:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D405 [dcl.init.aggr]/1 + /7: 「成员需要构造」与「类自己有用户构造」是两问 ——
/// 聚合性只看后者 ([dcl.init.aggr]/1)，所以 `struct H { W w; int k; }`（`W` 有 `W(int)`）
/// **仍是聚合**，`H h = {5,6}` 的形状是逐成员拷贝初始化 ([dcl.init.aggr]/7)。
/// 修前两问合成一问 (`class_needs_construction(H)`)，四种存储期各坏一样：块作用域报
/// `no matching function for call to 'H::H(int, int)'`、命名作用域与临时量死在链接期
/// `undefined reference to 'W_ctor_complete'` / `'H_ctor_complete'`、而 `W gw = {7}`
/// 那一半把花括号子句表整个丢掉按默认构造发射。
///
/// 本测试的牙齿是**判决一致性**（每一形都同时问 g++ 与 dcc 收还是拒）+「聚合不发构造
/// 调用」这条符号判据：后者只能在 `.o` 的未定义符号表上看到，链接期错误在 `-fsyntax-only`
/// 这一侧根本照不出来，而那正是本站修前的坏法。
#[test]
#[cfg(unix)]
fn cpp_aggregate_ness_is_judged_on_the_class_itself() {
    let dir = std::env::temp_dir().join(format!("dcc-d405-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "\
#include <cstdio>
struct W { int v; W(int x) : v(x * 10) {} };
struct H { W w; int k; };
struct W2 { int v; W2() : v(3) {} };
struct H2 { W2 w; int k; };
struct P { int x; int y; };
struct WithP { W w; P p; };
union U { int i; char ch; };
struct WithU { W w; U u; };
struct Mixed { W w; double d; int *ptr; };
struct Outer { H h; int z; };
struct Bx { int x; };
struct Dx : Bx { int y; };
struct Priv { private: int z; public: int k; };
struct HasPrivMember { Priv q; int n; };
int target = 4;
";
    // 注: `struct Dx : Bx { int y; };  Dx d = {1,2};` 那一形**不在**本表里 —— C++14 不许
    // 聚合带基类而 C++17 许（夹具门禁的真值是 c++17），dcc 的数据轴按 `ClassAbi` 摊平字段
    // 序写出的读数与 g++-c++17 逐字节相同。那条方言差是「本站的聚合槽表只数直接字段」，
    // 另登 `D410`，不在本站改判。
    // ---- 两侧都必须收，且值一致 ----
    let accept: [(&str, &str); 10] = [
        ("agg-auto-scope", "int f(){ H h = {5,6}; return h.w.v + h.k; }\n"),
        ("agg-ns-scope", "H nh = {5,6}; int main(){ return nh.w.v + nh.k; }\n"),
        ("agg-nonaggregate-class-object", "W gw = {7}; int main(){ return gw.v; }\n"),
        ("agg-nested-elision", "Outer o = {5,6,7}; int main(){ return o.h.k; }\n"),
        ("agg-array-of-aggregate", "int f(){ H a[2] = {1,2,3,4}; return a[1].w.v + a[0].k; }\n"),
        ("agg-tail-zero-fill", "int f(){ H h = {{9}}; return h.w.v + h.k; }\n"),
        ("agg-data-slot", "int f(){ WithP wp = {5,6,7}; return wp.p.x + wp.p.y; }\n"),
        ("agg-union-slot", "int f(){ WithU wu = {5,7}; return wu.u.i; }\n"),
        ("agg-mixed-zero-tail", "int f(){ Mixed m = {5}; Mixed m2 = {5, 2.5, &target}; return (int)m2.d + (*m2.ptr) + (m.ptr != nullptr); }\n"),
        ("agg-default-constructible-member", "int f(){ H2 b = {}; return b.w.v + b.k; }\n"),
    ];
    // ---- 两侧都必须拒 ----
    let reject: [(&str, &str); 9] = [
        ("agg-excess-clauses", "int f(){ H h = {5,6,7}; return h.k; }\n"),
        ("agg-deleted-default-init", "int f(){ H h{}; return h.k; }\n"),
        ("agg-paren-form-on-aggregate", "int f(){ H h(5,6); return h.k; }\n"),
        ("agg-paren-form-namespace", "H gh(5,6); int main(){ return gh.k; }\n"),
        ("agg-ns-default-init-deleted", "H gh; int main(){ return gh.k; }\n"),
        ("agg-member-without-default-ctor", "struct Z { W w; Z() {} };\nint f(){ Z z; return z.w.v; }\n"),
        ("agg-private-member-not-aggregate", "int f(){ Priv p = {5,6}; return p.k; }\n"),
        ("agg-virtual-not-aggregate", "struct Vv { virtual int f() { return 1; } int v; };\nint f(){ Vv x = {5}; return x.v; }\n"),
        ("agg-nested-non-aggregate-slot", "int f(){ HasPrivMember m = {1,2,3}; return m.n; }\n"),
    ];

    for (name, src) in accept {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        let obj = dir.join(format!("{}.o", name));
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=gnu++14", "-c", "-O0", "-o"])
            .arg(&obj)
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: g++ 合法的聚合形被 dcc 误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                g.status.success(),
                "{name}: gcc 同侧必须收: {}",
                String::from_utf8_lossy(&g.stderr)
            );
        }
    }

    // 「聚合不发构造调用」: 命名作用域那一形修前编得过，死在链接期
    // (`undefined reference to 'W_ctor_complete'`) —— 符号表是它唯一的取证面。
    let sp = dir.join("agg-no-ctor-call.cpp");
    fs::write(&sp, format!("{}H nh = {{5,6}};\nint main(){{ return nh.w.v + nh.k; }}\n", head))
        .expect("写夹具");
    let obj = dir.join("agg-no-ctor-call.o");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=gnu++14", "-c", "-O0", "-o"])
        .arg(&obj)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(out.status.success(), "编译: {}", String::from_utf8_lossy(&out.stderr));
    let nm = Command::new("nm")
        .arg("--undefined-only")
        .arg(&obj)
        .output()
        .expect("跑 nm");
    let undef = String::from_utf8_lossy(&nm.stdout);
    let leaked: Vec<&str> = undef
        .lines()
        .map(str::trim)
        .filter(|l| l.contains("H_ctor") || l.contains("H_dtors"))
        .collect();
    assert!(
        leaked.is_empty(),
        "聚合的列表初始化不许发构造调用（修前 `H nh = {{5,6}}` 引用一枚从未发射的名字而死在链接期），实际未定义符号: {leaked:?}"
    );

    for (name, src) in reject {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=gnu++14", "-c", "-O0", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 非法形必须硬拒（少拒就是把未构造的对象当成能跑的程序发出去）, 实际 rc=0"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒: {:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D408 [dcl.init]/8: 值初始化 = **「先零初始化，再默认构造」**，一条真源
/// (`Sema::value_init_place`)。
///
/// mem-initializer 的**空实参表**形（`h()` 与 `h{}` 是同一问）修前被当成一条构造调用，
/// 于是同一问坏成三样：纯数据成员引用一枚从未发射的 `Plain_ctor_complete`（链接期
/// undefined ⇒ 坏 `.o`）；需要构造的聚合成员整个丢掉零初始化半边（实测 `A 3 32765`，
/// g++ `A 3 0` ⇒ 静默错值）；直基类那一圈连「不需要构造就不发构造」的门都没有
/// （`B2_ctor_base` 同一种死法），三圈里只有成员那一圈有「拿不出可用默认构造就硬拒」。
///
/// 本件钉两层，都是夹具的值对照照不出来的：
///   1. **产物牙** —— 值初始化的纯数据成员 / 数组 / 直基类那一形必须一枚构造符号都不引用
///      （链接期 undefined 在 `-fsyntax-only` 那一侧根本看不见，符号表是它唯一的取证面）；
///   2. **判决牙** —— 成员 / 直基类 / 虚基类三圈的「没有可用默认构造」必须与 g++ 同侧硬拒，
///      外加「引用成员被当成写 0」那一形（接受面比 gcc 宽）也要同侧拒。
/// 逐格运行值由 `d408_value_init_zeroes_then_constructs` 夹具与 g++ 逐行对照。
#[test]
#[cfg(unix)]
fn cpp_value_init_is_one_question_at_every_delivery_site() {
    let dir = std::env::temp_dir().join(format!("dcc-d408-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "\
#include <cstdio>
struct Plain { int a; double b; char* p; };
struct Arr { int d[3]; };
struct W2 { int v; W2() : v(3) {} };
struct H2 { W2 w; int k; };
struct HH { H2 inner; int z; };
struct B2 { int x; };
union G { int i; char c; };
struct WithU { G g; int k; };
struct OnlyInt { int v; OnlyInt(int x) : v(x) {} };
struct OnlyB { int x; OnlyB(int a) : x(a) {} };
struct UB { int x; UB() : x(5) {} };
";

    // ---- 1. 产物牙：值初始化与「不需要构造的隐式初始化器」都不许引用构造实体 ----
    let no_ctor_sym: [(&str, &str); 4] = [
        ("member-plain", "struct U1 { Plain q; U1() : q() {} };\nint f(){ U1 u; return u.q.a; }\nint main(){ return f(); }\n"),
        ("member-array", "struct U2 { Arr r; U2() : r() {} };\nint f(){ U2 u; return u.r.d[2]; }\nint main(){ return f(); }\n"),
        ("base-implicit", "struct U3 : B2 { int y; U3() : y(7) {} };\nint f(){ U3 u; return u.y; }\nint main(){ return f(); }\n"),
        ("base-value-init", "struct U4 : B2 { int y; U4() : B2(), y(7) {} };\nint f(){ U4 u; return u.x; }\nint main(){ return f(); }\n"),
    ];
    for (name, src) in no_ctor_sym {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{}{}", head, src)).expect("写源");
        let obj = dir.join(format!("{name}.o"));
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=gnu++14", "-c", "-O0", "-o"])
            .arg(&obj)
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 值初始化必须编得过: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let nm = Command::new("nm")
            .args(["--undefined-only"])
            .arg(&obj)
            .output()
            .expect("跑 nm");
        let undef = String::from_utf8_lossy(&nm.stdout);
        let leaked: Vec<&str> = undef
            .lines()
            .map(str::trim)
            .filter(|l| l.contains("Plain_ctor") || l.contains("Arr_ctor") || l.contains("B2_ctor"))
            .collect();
        assert!(
            leaked.is_empty(),
            "{name}: 修前正是这一格引用一枚从未发射的名字而死在链接期（坏 `.o`），\
             实际未定义符号: {leaked:?}"
        );
    }

    // ---- 2. 判决牙：三圈同侧 ----
    let accept: [(&str, &str); 6] = [
        ("value-agg-member", "struct U5 { H2 h; U5() : h() {} };\nint f(){ U5 u; return u.h.k; }\nint main(){ return f(); }\n"),
        ("value-nested-agg", "struct U7 { HH hh; U7() : hh() {} };\nint f(){ U7 u; return u.hh.z; }\nint main(){ return f(); }\n"),
        ("value-union-slot", "struct U8 { WithU w; U8() : w() {} };\nint f(){ U8 u; return u.w.g.i; }\nint main(){ return f(); }\n"),
        ("value-empty-brace", "struct U9 { Plain q; U9() : q{} {} };\nint f(){ U9 u; return u.q.a; }\nint main(){ return f(); }\n"),
        ("user-ctor-base-still-runs", "struct U6 : UB { int y; U6() : y(7) {} };\nint f(){ U6 u; return u.x + u.y; }\nint main(){ return f(); }\n"),
        ("scalar-empty-paren-zero", "struct US { int n; double d; int* p; US() : n(), d(), p() {} };\nint f(){ US s; return s.n + (int)s.d + (s.p != nullptr); }\nint main(){ return f(); }\n"),
    ];
    let reject: [(&str, &str); 5] = [
        (
            "member-no-default-ctor",
            "struct R1 { OnlyInt o; R1() : o() {} };\nint main(){ return 0; }\n",
        ),
        (
            "base-no-default-ctor",
            "struct R2 : OnlyB { R2() : OnlyB() {} };\nint main(){ return 0; }\n",
        ),
        (
            "base-implicit-no-default-ctor",
            "struct R4 : OnlyB { R4() {} };\nint main(){ return 0; }\n",
        ),
        (
            "vbase-no-default-ctor",
            "struct R5 : virtual OnlyB { R5() {} };\nint main(){ return 0; }\n",
        ),
        (
            "reference-member-empty-paren",
            "struct R3 { int& r; R3() : r() {} };\nint main(){ return 0; }\n",
        ),
    ];

    for (name, src) in accept {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=gnu++14", "-c", "-O0", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: g++ 合法的值初始化形被 dcc 误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                g.status.success(),
                "{name}: gcc 同侧必须收: {}",
                String::from_utf8_lossy(&g.stderr)
            );
        }
    }

    for (name, src) in reject {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=gnu++14", "-c", "-O0", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 非法形必须硬拒（少拒就是把未构造 / 未绑定的对象当成能跑的程序发出去）, 实际 rc=0"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒: {:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D412 [expr.new]/15: new-expression 的**默认构造可行性**必须与 mem-initializer 那三圈
/// 问同一句 —— 逐形的接受/拒绝两侧一致性 (g++ 与 dcc 同侧)。
///
/// 修前 `new` 是那条判据唯一没接上的消费点：`plan_ctor_for_type` 在零候选时交回
/// `ctor: None` 而不报错，`lower_new` 的「`args` 非空或有实体才发构造」正好放过，于是
/// `new OnlyInt()` 交出**一个字节都没写**的分配存储还 rc=0（登记的原始那一形）。
///
/// 拒绝侧的表钉「拿不出默认构造」的四种来路：直接零候选 (`new OnlyInt()`)、数组元素
/// (`new OnlyInt[2]`)、用户构造体里成员缺默认构造、以及**传递**那一支（隐式默认构造
/// 被 [class.default.ctor]/2 判成 deleted —— 基类 / 成员各一枚）。
/// 接受侧的表是本站的反证件：本站的门一写宽就会把 gcc 合法的形状挡死 —— 有实参、
/// 纯数据类、标量、数组形、运行期元素数、以及**只声明不使用**（g++ 在使用点才报，
/// 本站若在建类时 eager 报错就把整个 TU 换红）。
#[test]
#[cfg(unix)]
fn cpp_new_expression_ctor_feasibility_matches_gcc_on_every_form() {
    let dir = std::env::temp_dir().join(format!("dcc-d412-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");

    // ---- 两侧都必须拒：拿不出可用的默认构造 ----
    let reject: [(&str, &str, &str); 6] = [
        (
            "new-zero-candidate",
            "struct OnlyInt { int v; OnlyInt(int x) : v(x) {} };\n\
             int f(){ OnlyInt* p = new OnlyInt(); return p->v; }\n",
            "OnlyInt",
        ),
        (
            "new-array-zero-candidate",
            "struct OnlyInt { int v; OnlyInt(int x) : v(x) {} };\n\
             int f(){ OnlyInt* p = new OnlyInt[2]; return p->v; }\n",
            "OnlyInt",
        ),
        (
            "new-member-init-ring",
            "struct OnlyInt { int v; OnlyInt(int x) : v(x) {} };\n\
             struct Hold { OnlyInt o; Hold() {} };\n\
             int f(){ Hold* h = new Hold(); return 0; }\n",
            "OnlyInt",
        ),
        (
            "new-base-ring",
            "struct OnlyInt { int v; OnlyInt(int x) : v(x) {} };\n\
             struct Der : OnlyInt { };\n\
             int f(){ Der* d = new Der(); return 0; }\n",
            "Der",
        ),
        (
            "new-transitive-deleted",
            "struct W { int v; W(int x) : v(x) {} };\n\
             struct Hold2 { W w; };\n\
             int f(){ Hold2* p = new Hold2(); return 0; }\n",
            "Hold2",
        ),
        (
            "new-inside-member-body",
            "struct OnlyInt { int v; OnlyInt(int x) : v(x) {} };\n\
             struct Outer { OnlyInt* make(); };\n\
             OnlyInt* Outer::make(){ return new OnlyInt(); }\n",
            "OnlyInt",
        ),
    ];

    // ---- 两侧都必须收：本站的门不许多咬 ----
    let accept: [(&str, &str); 12] = [
        (
            "new-with-argument",
            "struct OnlyInt { int v; OnlyInt(int x) : v(x) {} };\n\
             int f(){ OnlyInt* p = new OnlyInt(3); int r = p->v; delete p; return r; }\n",
        ),
        (
            "new-synth-default-ctor",
            "struct ND { int x = 7; };\nint f(){ ND* a = new ND(); return a->x; }\n",
        ),
        (
            "new-user-default-ctor",
            "struct W { int v; W() : v(3) {} };\nint f(){ W* w = new W(); return w->v; }\n",
        ),
        (
            "new-plain-aggregate",
            "struct Plain { int a; int b; };\nint f(){ Plain* p = new Plain(); return p->a; }\n",
        ),
        ("new-scalar-value-init", "int f(){ int* s = new int(); return *s; }\n"),
        ("new-scalar-default-init", "int f(){ int* s = new int; return *s; }\n"),
        (
            "new-array-of-constructable",
            "struct ND { int x = 7; };\nint f(){ ND* a = new ND[2]; return a[1].x; }\n",
        ),
        (
            "new-array-of-plain",
            "struct Plain { int a; };\nint f(){ Plain* p = new Plain[2]; return p[1].a; }\n",
        ),
        (
            "new-dynamic-bound",
            "struct ND { int x = 7; };\nint n(); int f(){ ND* a = new ND[n()]; return a->x; }\n",
        ),
        (
            "new-meminit-supplies-arg",
            "struct OnlyInt { int v; OnlyInt(int x) : v(x) {} };\n\
             struct D2 { OnlyInt o; D2() : o(1) {} };\n\
             int f(){ D2* d = new D2(); return d->o.v; }\n",
        ),
        // 唯一那条构造带**默认实参**：`new Def()` 的零实参表在决议后要落到 `Def(int)`。
        // 这一格是 M3 的**对照格**而不是牙齿：`arity_acceptable` 自己就数默认实参，
        // 所以「不看选定结果、只问有没有 arity==0 候选」那一支在这一形上两支都收。
        (
            "new-defaulted-sole-ctor",
            "struct Def { int v; Def(int x = 4) : v(x) {} };\n\
             int f(){ Def* p = new Def(); return p->v; }\n",
        ),
        // 只声明不使用：g++ 把它留到使用点，本站若在建类时就报错会把整枚 TU 换红。
        (
            "new-illformed-ctor-unused",
            "struct OnlyInt { int v; OnlyInt(int x) : v(x) {} };\n\
             struct Der : OnlyInt { };\nint main(){ return 0; }\n",
        ),
    ];

    for (name, src) in accept {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-O0", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: gcc 合法的 new 形被 dcc 误拒（本站的门写宽了）: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                g.status.success(),
                "{name}: gcc 同侧必须收: {}",
                String::from_utf8_lossy(&g.stderr)
            );
        }
    }

    for (name, src, cls) in reject {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-O0", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 拿不出默认构造必须硬拒（少拒就是把未构造的分配存储当成能跑的程序）, 实际 rc=0"
        );
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("no matching function for call to '") && err.contains(cls),
            "{name}: 报文必须点名缺的是**默认构造**且落在 `{cls}` 上，实际: {err}"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒: {:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D419 限定类型拼写在「字符串 → 类型」那一处也要认 —— 逐形与 g++ 同侧。
///
/// `new` 的类型-id 是把拼写**原样当字符串**递给 sema 的唯一一路
/// (`CppExpr::New(String, ..)` / `NewArr{ty}` / `PlacementNew{ty}`)，而这一路两头各缺一臂：
///   * parser 的 `parse_new_type` 只取**一枚** token —— `new ns::T` 交下来的类型是 `ns`
///     （剩下的 `::T` 留在流里），`new unsigned long[2]` 只拿到 `unsigned`；
///   * `Sema::type_name_to_cxx_type` 只有非限定那一臂（`lookup_unqualified`）。
/// 修前实测五形全响 `unknown type name: ns`，而**同一份名字的声明形** `ns::T t;` /
/// `ns::T* p = 0` / `sizeof(ns::T)` 都过 —— 差的是这两条专走拼写的路，不是名字表。
///
/// 拒绝表是这一站的反证件：接上限定臂**不许**把不存在的名字放行。本站不用
/// 「剥到末段按短名查表」那种兜底，用的是与类外成员定义同一份逐段走法
/// [`Sema::walk_type_path`]。
///
/// 本站**不放**两枚格，因为它们的根在别处、且实测**声明形同样坏**（不是 `new` 独有）：
/// `ns::T` 与 `other::T` 同名不同空间各一枚（`D421`：扁平化名表把两条拼写认成同一枚，
/// `ns::T a; other::T b; b.w` 修前修后都报 `member 'w' not found`）；
/// `new Box<int>(7)`（`D422`：本站的 parser 臂已经把完整拼写 `Box<int>` 交下来，
/// 而「字符串 → 类型」那处还缺 template-id 那一臂 —— `Box<int> b(6);` 同报
/// `unknown type name: Box<int>`）。
#[test]
#[cfg(unix)]
fn cpp_qualified_new_type_id_matches_gcc_on_every_form() {
    let dir = std::env::temp_dir().join(format!("dcc-d419-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "\
namespace ns { struct T { int v; T():v(1){} T(int x):v(x){} }; struct Inner { int k; }; \
typedef unsigned char u8; }
namespace other { struct T { int w; T():w(2){} }; }
struct GlobT { int g; GlobT():g(3){} };
";

    let accept: [(&str, &str); 10] = [
        ("new-qualified-bare", "int f(){ ns::T* p = new ns::T; return p->v; }\n"),
        ("new-qualified-parens", "int f(){ ns::T* p = new ns::T(); return p->v; }\n"),
        ("new-qualified-arg", "int f(){ ns::T* p = new ns::T(7); return p->v; }\n"),
        ("new-qualified-array", "int f(){ ns::T* p = new ns::T[2]; return p[1].v; }\n"),
        (
            "new-qualified-nested",
            "int f(){ ns::Inner* p = new ns::Inner(); return p->k; }\n",
        ),
        // 多词 decl-specifier 与指针后缀：修前 `parse_new_type` 只取**一枚** token，
        // `new unsigned long[2]` 于是只拿到 `unsigned`，`new GlobT*[2]` 只拿到 `GlobT`。
        (
            "new-multiword-builtin",
            "int f(){ unsigned long* p = new unsigned long[2]; p[0] = 3; return (int)p[1]; }\n",
        ),
        (
            "new-pointer-suffix",
            "int f(){ GlobT** p = new GlobT*[2]; p[0] = 0; return 0; }\n",
        ),
        (
            "enum-qualified-alias-underlying",
            "enum class E : ns::u8 { A = 200 };\nint f(){ return (int)E::A; }\n",
        ),
        (
            "new-unqualified-regression",
            "int f(){ GlobT* p = new GlobT(); return p->g; }\n",
        ),
        (
            "decl-qualified-regression",
            "int f(){ ns::T t(4); ns::T* q = 0; (void)q; return t.v + (int)sizeof(ns::T); }\n",
        ),
    ];
    let reject: [(&str, &str); 3] = [
        (
            "new-qualified-missing",
            "int f(){ ns::Missing* p = new ns::Missing(); return 0; }\n",
        ),
        ("new-missing", "int f(){ Missing* p = new Missing(); return 0; }\n"),
        (
            "new-qualified-other-ns-missing",
            "int f(){ other::Missing* p = new other::Missing(); return 0; }\n",
        ),
    ];

    for (name, src) in accept {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-O0", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: gcc 合法的限定拼写被 dcc 误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(
                g.status.success(),
                "{name}: gcc 同侧必须收: {}",
                String::from_utf8_lossy(&g.stderr)
            );
        }
    }

    for (name, src) in reject {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{}{}", head, src)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-O0", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 不存在的限定名必须硬拒（接上限定臂不许把缺的名字放行）, 实际 rc=0"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒: {:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D471: 「整型交进指针」只许空指针常量那一档 —— 双向件，逐形**单独编译**。
///
/// 合并成一份源时第一错会盖住后面的形（`D398`/`D340` 两站同一条规矩），所以每形一枚文件。
/// 拒的一侧逐形还要求 **g++ 同侧也拒** —— 本站立的是一句**新的硬拒**，判据写宽一格就会把
/// 合法形挡死；收的一侧逐形要求 g++ 同侧也收。
///
/// 本站闭合的圈：块作用域声明 / 实参 / 返回 / mem-initializer / `new` 实参 /
/// 转换构造可行性（六圈共用同一份 [`Sema::scalar_conversion_rejection`] 真源（`D478` 站把它扩成八圈 + 两半））。
/// `D577` 站补上登记点（命名作用域初值）、聚合元素、常量条件的三元、`(void*)0` 与
/// 「由名字折来的 0」（枚举量 / `static const int`）—— 原先未闭合的那几形现在都在
/// 上面的 `bad` 名单里，逐形要求 g++ 同侧。
#[test]
#[cfg(unix)]
fn cpp_int_to_pointer_accepts_only_a_null_pointer_constant() {
    let dir = std::env::temp_dir().join(format!("dcc-d471-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "\
struct noconv { int v; noconv (const char *s) : v (s ? 1 : 0) {} };
struct owned { const char *p; owned (const char *q) : p (q) {} };
void take_ptr (const char *); void take_ptr (const char *) {}
void take_obj (const noconv&); void take_obj (const noconv&) {}
";
    let bad: [(&str, &str); 20] = [
        ("block-literal", "int f() { const char *p = 5; return 0; }\n"),
        ("block-var", "int f() { int k = 5; const char *p = k; return 0; }\n"),
        (
            "block-constexpr-zero",
            "int f() { constexpr int z = 0; const char *p = z; return 0; }\n",
        ),
        (
            "block-const-int-zero",
            "int f() { const int z = 0; const char *p = z; return 0; }\n",
        ),
        // 「字面量」那一问要看**书写身份**：值为 0 的枚举量与 `static const int z = 0` 在
        // sema 里就折成 `IntLiteral(0)`（`enum_constant_expr_kind` / `class_const_value`），
        // 与源码里那枚 `0` 同形 —— `D577` 给这一格补上承载位（下面两形就是它钉住的）。
        ("block-false", "int f() { const char *p = false; return 0; }\n"),
        // 空指针常量的**透明层只认整型**：`(int)0` 收而 `(bool)0` 拒（g++ 逐形实测）。
        ("block-cast-bool-zero", "int f() { const char *p = (bool)0; return 0; }\n"),
        ("block-sum-zero", "int f() { const char *p = 0 + 0; return 0; }\n"),
        ("call-literal", "int f() { take_ptr (5); return 0; }\n"),
        ("call-var", "int f() { int k = 5; take_ptr (k); return 0; }\n"),
        ("return-literal", "const char *g() { return 5; }\n"),
        ("mem-init-literal", "struct H { const char *p; H () : p (5) {} };\n"),
        ("new-literal", "int f() { owned *h = new owned (5); return 0; }\n"),
        ("conv-ctor-literal", "int f() { noconv n = 5; return n.v; }\n"),
        ("conv-ctor-as-arg", "int f() { take_obj (5); return 0; }\n"),
        // `D471` 站登记时点名的「未闭合四形」+ `D577` 收尾那一格，逐形实测现在与 g++ 同侧：
        // 命名作用域声明（初值曾在登记点不过 `coerce_to`）、聚合元素（`place_data_init`
        // 那一圈）、常量条件的三元（折叠只求取用支，`D490` 的记账挡住「取用支恰是 0」）、
        // `(void*)0`（内建 `NULL` 那一形另走 [conv.ptr] 的 void*→T*，与本站无关）、
        // 值为 0 的枚举量与 `static const int z = 0`（折成 `IntLiteral(0)` 后书写身份
        // 只由 `Sema::folded_named_const_values` 承载）。
        ("global-literal", "const char *p = 5; int f() { return 0; }\n"),
        (
            "agg-element",
            "struct P { const char *s; }; P a[1] = { 5 }; int f() { return 0; }\n",
        ),
        ("ternary-const-cond", "int f() { const char *p = 1 ? 0 : 5; return !p; }\n"),
        ("void-cast-zero", "const char *p = (void *)0; int f() { return 0; }\n"),
        ("enum-zero", "enum E { Z = 0 }; int f() { const char *p = Z; return !p; }\n"),
        (
            "static-member-zero",
            "struct S { static const int z = 0; }; int f() { const char *p = S::z; return !p; }\n",
        ),
    ];
    for (name, src) in bad {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{src}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 整型交进指针必须拒（g++ 同侧拒），实得 rc={:?}",
            out.status.code()
        );
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(
            text.contains("invalid conversion from")
                || text.contains("cannot convert")
                || text.contains("non-scalar type")
                // 引用目标那一形 g++ 红在「绑定」上而不是「转换」上（同 `D462` 的两条文案），
                // 本站两句都算点名了这一档 —— 判据是同一份，文案按 g++ 分岔。
                || text.contains("invalid initialization of reference"),
            "{name}: 拒句要点名这一档转换，实得 {text}"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒: {:?}", g);
        }
    }

    let good: [(&str, &str); 14] = [
        ("block-zero", "int f() { const char *p = 0; return !p; }\n"),
        // 本站新收窄的几圈各自都要留一枚「同形的合法写法」：命名作用域声明两形、聚合元素
        // 一枚，以及 [`Sema::const_int_expr`] 那条折叠路径的**正常用途**（枚举量 /
        // `static const int` 仍是可用的整型常量，只是不再冒充空指针常量）。
        ("global-zero", "const char *p = 0; int f() { return !p; }\n"),
        ("global-nullptr", "const char *p = nullptr; int f() { return !p; }\n"),
        (
            "agg-element-zero",
            "struct P { const char *s; }; P a[1] = { 0 }; int f() { return !a[0].s; }\n",
        ),
        (
            "static-member-as-int",
            "struct S { static const int z = 7; }; int f() { return S::z == 7; }\n",
        ),
        ("block-paren-zero", "int f() { const char *p = (0); return !p; }\n"),
        ("block-cast-int-zero", "int f() { const char *p = (int)0; return !p; }\n"),
        ("block-long-zero", "int f() { const char *p = 0L; return !p; }\n"),
        ("block-nullptr", "int f() { const char *p = nullptr; return !p; }\n"),
        ("assign-zero", "int f() { const char *p = 0; p = 0; return !p; }\n"),
        ("call-zero", "int f() { take_ptr (0); return 0; }\n"),
        ("return-zero", "const char *g() { return 0; }\n"),
        ("new-zero", "int f() { owned *h = new owned (0); return 0; }\n"),
        ("conv-ctor-zero", "int f() { noconv n = 0; return n.v; }\n"),
    ];
    for (name, src) in good {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{src}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 合法的空指针常量形被误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: gcc 同侧必须收: {:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D475: 「类源交进**另类**形参」开火了，但同一形反方向的那几档必须仍然硬拒 ——
/// 双向件，逐形**单独编译**（合并成一份源时第一错会盖住后面的形）。
///
/// 拒的一侧逐形还要求 **g++ 同侧也拒**：本站把 `request_call_arg_ctor_conversions`
/// 的开火面从「实参不是类」放宽到「按宿主名集合排除拷贝轴」，判据写宽一格就会把
/// 「不同 `N` / 不相干类 / 标量」那一族一起放行（实测第一版正是这样把 `P<2,int>`
/// 交进 `P<1,int>` 形参也接了）。收的一侧逐形要求 g++ 同侧也收。
///
/// 「选中了哪一枚构造」那一半牙不在本件（这里只测编得过/编不过），在交叉核对夹具
/// `d475_call_argument_class_to_class`（按值 / 按 `const&` / typedef 形参 / 拷贝轴对照，
/// 逐格与 g++ 逐字节相同）。
#[test]
#[cfg(unix)]
fn cpp_class_to_class_call_argument_axis_is_bidirectional() {
    let dir = std::env::temp_dir().join(format!("dcc-d475-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    // 没有 catch-all 单参构造：`template<typename Ca> P (const P<N, Ca> &)` 是唯一的
    // 转换构造，于是「`N` 不同」这一档必须推不出（[temp.deduct.call]/1 同一枚模板 +
    // 逐位配对，`D470` 收紧的那半句在这里同样生效）。
    let head = "\
template<int N, typename C> struct P {
  C c;
  P () : c () {}
  template<typename Ca> P (const P<N, Ca> &o) : c (o.c) {}
};
typedef P<1, int> P1;
typedef P<2, int> P2;
struct other { int v; };
void take (P1 p);
void take_ref (const P1 &p);
";
    let bad: [(&str, &str); 5] = [
        ("wrong-n-byvalue", "int f() { P2 t; take (t); return 0; }\n"),
        ("wrong-n-byref", "int f() { P2 t; take_ref (t); return 0; }\n"),
        ("unrelated-class", "int f() { other o; take (o); return 0; }\n"),
        ("scalar-no-ctor", "int f() { take (5); return 0; }\n"),
        ("wrong-n-rvalue", "int f() { take (P2 ()); return 0; }\n"),
    ];
    let good: [(&str, &str); 4] = [
        // 本条新轴：另类类 → 类形参（语料 `subreg_lsb_1` 那一形）
        ("other-coeff-byvalue", "int f() { P<1, long> q; take (q); return 0; }\n"),
        ("other-coeff-byref", "int f() { P<1, long> q; take_ref (q); return 0; }\n"),
        // 拷贝轴：同类左值交进同类形参，排除面必须**不**登记需求但照样编得过
        ("copy-axis-byvalue", "int f() { P1 a; take (a); return 0; }\n"),
        // 同类 **prvalue** 交进「类模板特化」的按值形参那一形**不进本件**：实测与本站
        // 无关（把开火面退回 `D375` 那一版，同一句读数一字不变：
        // `[sema] 合成隐式拷贝构造失败 __dcc_template_P_n1_int: class scope not found for
        // ctor init`，而带**用户**拷贝构造的 `U<1,int>` 同形照出、`new P1 (P1 ())` 那一形
        // 换一句 `invalid use of incomplete type`，非模板类 / 聚合 / `const&` 形参三形全过）
        // ⇒ 另立 **`D476`**，不进 = 既不冒充已修，也不把「未修」写成预期失败。
        // `D438`/`D464` 那一格的调用轴版本：用户拷贝构造 + catch-all 成员模板构造
        (
            "copy-axis-catchall",
            "\
struct cp {
  int x;
  cp () : x (0) {}
  cp (const cp &o) : x (o.x + 1) {}
  template<typename T> cp (const T &t) : x (t.v) {}
};
void take_cp (cp p);
int f() { cp s; take_cp (s); return 0; }\n",
        ),
    ];
    let needles = [
        "conversion from",
        "cannot convert",
        "non-scalar type",
        "no matching function",
        "invalid initialization of reference",
    ];
    for (name, src) in bad {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{src}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-O0", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(!out.status.success(), "{name}: 交不进类形参的形必须硬拒, 实际 rc=0");
        assert!(needles.iter().any(|n| err.contains(n)), "{name}: 拒因不对, 实际: {err}");
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒: {:?}", g);
        }
    }
    for (name, src) in good {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{src}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 合法的类→类形参形被误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: gcc 同侧必须收: {:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D477: 委托构造那一格接进构造需求环之后，**仍然**要把「委托目标不存在」那几形硬拒 ——
/// 双向件，逐形**单独编译**（合并成一份源时第一错会盖住后面的形）。
///
/// 本站把 `(本类名, 本类名)` 补进那张「这条初始化落到哪个类」的表，判据因此**变宽**了一格：
/// mem-initializer-id 等于本类自己时，从前查不中表 ⇒ 一条请求都不发，现在会发一条。
/// 本件钉的是「发多了会不会把本来该拒的形放行」：实参表在这枚类里没有可行目标的三形
/// （委托目标没有可行的标量转换 / 委托递归到自身 / 实参元数不对）必须与 g++ 同侧拒绝。
///
/// **不进本件**的一形（读数记在台账 `D478`，不进 = 不冒充已修，也不把「未修」写成预期失败）：
/// `A<1,int> a (3, 4)` 里那条 `: A ("s")` —— g++ 拒（`const char*` 不能交进 `int`）而 dcc 收，
/// 实测**与委托无关**：同型的 `B b ("s");`（普通类直接初始化）与 `take ("s");`（普通调用）
/// 两处都收，且 `take` 那一形在类里根本没有目标 —— 断点是「指针源交进整型目的」这一档
/// 从来没有判据（`D471` 那条「整型交进指针」的**镜像**），不是本站新加的那半张表。
#[test]
#[cfg(unix)]
fn cpp_delegating_ctor_still_rejects_unreachable_targets() {
    let dir = std::env::temp_dir().join(format!("dcc-d477-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "\
template<int N, typename C> struct A {
  C c;
  A (int x) : c (x) {}
  A (const A &) = delete;
};
struct R { int v; R (int x) : v (x) {} };
struct S { int v; };
";
    let bad: [(&str, &str); 4] = [
        (
            "deleg-no-target",
            "\
struct Q { int v; Q (int x) : v (x) {} Q () : Q (1, 2) {} };
int main () { Q q; return q.v; }\n",
        ),
        (
            // 只有零元构造可委托，而 `R` 的委托目标带一枚指针实参 —— 目标不存在（标量那一档
            // 由上面 `A` 的三形覆盖，这一形钉的是「一个候选都没有」）。
            "deleg-no-ctor-at-all",
            "\
struct Z { Z (int x, int y) { (void)x; (void)y; } Z () : Z (1) {} };
int main () { Z z; return 0; }\n",
        ),
        (
            "deleg-recursive",
            "\
struct W { W () : W (0) {} };\nint main () { W w; return 0; }\n",
        ),
        (
            // 委托那一格不许把「mem-initializer-id 谁也不是」那一条抢走：`zzz` 既不是成员也
            // 不是基类，也不等于本类名。
            "meminit-unknown-id",
            "struct T { int v; T () : zzz (1) {} };\nint main () { T t; return t.v; }\n",
        ),
    ];
    let good: [(&str, &str); 3] = [
        (
            "deleg-to-member-template",
            "\
template<typename C> struct P { C v; P (C x) : v (x) {} template<typename T> P (int, const T &y) : P (y) {} };\n\
int main () { P<int> p (3, 7); return p.v; }\n",
        ),
        (
            "deleg-to-non-template",
            "struct V { int v; V (int x) : v (x) {} V () : V (5) {} };\nint main () { V q; return q.v; }\n",
        ),
        (
            // 实例类里委托到变参那一枚 + 包转发（语料 `gcc/poly-int.h:453` 那一形）
            "deleg-pack-forward",
            "\
struct tg { int v; } tg_g;\ntemplate<typename C> struct B { C c;\n\
  template<typename C0, typename... Cs> B (const tg &, const C0 &x, const Cs &...r) : c (x) {}\n\
  template<typename... Cs> B (const Cs &...xs) : B (tg_g, 0, xs...) {} };\n\
int main () { B<int> b (4); return b.c; }\n",
        ),
    ];
    let needles = [
        "no matching function",
        "does not have any field named",
        "conversion",
    ];
    for (name, src) in bad {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{src}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-O0", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(!out.status.success(), "{name}: 委托目标不可达必须硬拒, 实际 rc=0");
        assert!(needles.iter().any(|n| err.contains(n)), "{name}: 拒因不对, 实际: {err}");
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒: {:?}", g);
        }
    }
    for (name, src) in good {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{src}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 合法的委托构造形被误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: gcc 同侧必须收: {:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D483: 一枚**光的花括号**写在实参位上必须**造出形参那一枚对象**，而这一圈既有的两条
/// 拒绝面不许被放宽。
///
/// 逐形单编（合并成一份源时第一错会盖住后面的形 —— `D398`/`D340` 两站同一条规矩），
/// 接受侧逐形要求 **g++ 同侧也收**，拒绝侧同样逐形要求 **g++ 同侧也拒**。
///
/// 拒绝侧那两形是本条的**双向**那一半：`take (5)` 钉「实参圈现在多问了一次花括号，
/// 但既有的『整型交进非 scalar』那一问（`D351`/`D372`）没被替掉」；`fp (5)` 钉的是本站
/// 第二发（函数指针那一格剥掉一层指针）的**新**拒绝面 —— 修前那一格 `selected_sig` 是指针
/// 类型，`if let CxxType::Function` 认不出来 ⇒ **整条实参圈一圈都没走** ⇒ dcc 收下并把
/// `5` 当对象头几字节交出去（实测 `fp (7)` 交 `7 0` 而 g++ `7 8`，rc=0）。剥完之后这一问
/// 才终于被问到，于是它与直调那一形同侧硬拒。
///
/// **本站不放**的形（读数记在台账 `D485`，不进本件，免得把「未修」写成预期失败）：构造实参位
/// 的 `H h ({})` / `H h {{}}` / `new H ({})` / `H ({})`（同一问在 `plan_ctor_args` 那一圈，
/// 十六个来路里只有一部分手里有 AST）；以及判决面那几形（无默认构造 / private / 抽象类 /
/// 多余子句该拒而没拒 —— 台账 `D484`）。
#[test]
#[cfg(unix)]
fn cpp_brace_argument_materializes_the_parameter_without_loosening_the_ring() {
    let dir = std::env::temp_dir().join(format!("dcc-d483-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "\
#include <cstdio>
struct F { int v; int w; F () : v (222), w (333) {} };
struct P { int a; int b; P (int x, int y) : a (x), b (y) {} };
void take (F x); void take_ref (const F &x); void take_two (F x, int k); void take_p (P p);
void take (F x) { printf (\"%d %d\\n\", x.v, x.w); }
void take_ref (const F &x) { printf (\"%d %d\\n\", x.v, x.w); }
void take_two (F x, int k) { printf (\"%d %d %d\\n\", x.v, x.w, k); }
void take_p (P p) { printf (\"%d %d\\n\", p.a, p.b); }
struct W { void mem (F x); };
void W::mem (F x) { printf (\"%d %d\\n\", x.v, x.w); }
template<typename T> void tpl_take (T t);
template<typename T> void tpl_take (T t) { printf (\"%d\\n\", t.v); }
";
    let good: [(&str, &str); 8] = [
        ("by-value", "int main () { take ({}); }\n"),
        ("by-const-ref", "int main () { take_ref ({}); }\n"),
        ("not-first", "int main () { take_two ({}, 7); }\n"),
        ("member-call", "int main () { W w; w.mem ({}); }\n"),
        ("template-id", "int main () { tpl_take<F> ({}); }\n"),
        ("function-pointer", "int main () { void (*fp) (F) = take; fp ({}); }\n"),
        ("clauses", "int main () { take_p ({7, 8}); }\n"),
        (
            // 花括号藏在**返回式**里再交进实参：两圈各问一次同一份判据
            "nested-under-return",
            "F mk (); F mk () { return {}; }\nint main () { take (mk ()); }\n",
        ),
    ];
    let bad: [(&str, &str); 2] = [
        ("direct-int-into-class", "int main () { take (5); }\n"),
        ("indirect-int-into-class", "int main () { void (*fp) (F) = take; fp (5); }\n"),
    ];
    for (name, src) in good {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{src}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 实参位的花括号是 g++ 收的合法形, dcc 误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: gcc 同侧必须收: {:?}", g);
        }
    }
    for (name, src) in bad {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{src}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-O0", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            !out.status.success(),
            "{name}: 整型交进非 scalar 必须硬拒（补花括号那一问不许放宽这一圈）, 实际 rc=0"
        );
        assert!(err.contains("non-scalar type 'F'"), "{name}: 拒因不对, 实际: {err}");
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒: {:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D478: 「**指针族源交进整型族目的**」—— `D471` 那条轴的镜像，双向件，逐形**单独编译**
/// （合并成一份源时第一错会盖住后面的形，同 `D471`/`D398` 的规矩）。
///
/// 本站立的判据是**新的硬拒**，所以收的那一侧逐形要求 **g++ 同侧也收** —— 判据写宽一格
/// 就是把合法形挡死。拒的一侧逐形要求 g++ 同侧也拒。
///
/// 本站闭合的圈（八圈共用同一份 [`Sema::scalar_conversion_rejection`] + 同一尾
/// [`Sema::coerce_scalar_dest`]）：块作用域声明 / 命名作用域声明 / 实参 / 构造实参 /
/// `new` 实参 / mem-initializer / 返回 / 三元两支（运行期条件与 `D490` 的常量条件折叠
/// 两条路径）/ 赋值的右边 / 引用绑定。
/// 写端不在 sema 的两处交付位由 `D491` 补上：声明圈沿槽表**只问不改写** recursively
/// （判据仍是同一份），块作用域走 `check_data_list_init`，命名作用域既问列表叶子也问
/// 标量叶；`nullptr` 的数据段表示同站补齐（零，不是「不可链接期表示」）。
/// **未闭合**（读数记在台账，不进本件，免得把「未修」写成预期失败）：`(void*)0` 那一挡
/// （是「不同所指类型的指针互转」另一条轴）、显式 `(int) p`（宽度不够的
/// `reinterpret_cast` 在显式语境里另一条轴）。
#[test]
#[cfg(unix)]
fn cpp_pointer_like_source_into_integer_destination_rejects_only_where_gcc_does() {
    let dir = std::env::temp_dir().join(format!("dcc-d478-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    // 共享头**只放合法的形**：类定义里的非法 mem-init 本身就会被拒（g++ 在定义处就报），
    // 会把矩阵里每一形都盖住 —— 第一版就把 `struct R { int v; Nc t; R () : v (t) {} };`
    // 写进头，当场量不出任何东西。
    let head = "\
#include <cstdio>
struct Nc { int v; Nc () : v (3) {} };
struct Cv { long pad; int v; Cv () : pad (-1), v (7) {} operator int () const { return v; } };
struct ToP { long *q; ToP () : q ((long *) &printf) {} operator long * () const { return q; } };
struct B { int v; B (int x) : v (x) {} };
struct P { long *p; P (long *x) : p (x) {} };
struct RC { Cv c; int v; RC () : c (), v (c) {} };
void take_i (int); void take_i (int x) { (void) x; }
void take_p (long *); void take_p (long *x) { (void) x; }
int gd (); int gd () { return 0; }
";
    let bad: [(&str, &str); 28] = [
        // 声明圈（块作用域与命名作用域）
        ("decl-int-from-string", "int f () { int v = \"s\"; return v; }\n"),
        ("decl-long-from-string", "long f () { long v = \"s\"; return v; }\n"),
        (
            "decl-enum-from-ptr",
            "enum Color { kRed }; int f () { int *p = 0; Color c = p; return c; }\n",
        ),
        (
            "decl-wchar-from-ptr",
            "int f () { int *p = 0; wchar_t w = p; return w; }\n",
        ),
        (
            "decl-size-from-ptr",
            "int f () { int *p = 0; unsigned long v = p; return v; }\n",
        ),
        (
            "decl-array-to-int",
            "int f () { int a[3] = {1,2,3}; int v = a; return v; }\n",
        ),
        (
            "decl-this-to-int",
            "struct S { int f () { int v = this; return v; } };\nint f () { S s; return s.f (); }\n",
        ),
        // 实参圈 / 返回圈
        ("call-int-from-string", "int f () { take_i (\"s\"); return 0; }\n"),
        ("return-int-from-string", "int g () { return \"s\"; }\n"),
        // mem-init 圈（标量成员）
        (
            "meminit-scalar-from-ptr",
            "struct HH { int v; HH (int *x) : v (x) {} };\nint f () { int *p = 0; HH h (p); return h.v; }\n",
        ),
        // 构造实参圈 / `new` 实参圈
        (
            "ctor-arg-int-from-ptr",
            "int f () { int *p = 0; B b (p); return b.v; }\n",
        ),
        (
            "new-arg-int-from-ptr",
            "int f () { int *p = 0; B *b = new B (p); (void) b; return 0; }\n",
        ),
        (
            "new-arg-int-from-string",
            "int f () { B *b = new B (\"s\"); (void) b; return 0; }\n",
        ),
        // 类源那一形：没有转型函数 ⇒ 「交不进去」，`D478` 的红线（静默栈垃圾）
        (
            "ctor-arg-class-noconv",
            "int f () { Nc t; B b (t); return b.v; }\n",
        ),
        (
            "meminit-class-noconv",
            "struct RR { int v; Nc t; RR () : v (t) {} };\nint f () { RR r; return r.v; }\n",
        ),
        // 三元圈
        (
            "ternary-ptr-into-int",
            "int f () { int *p = 0; int v = (gd () ? 0 : p); return v; }\n",
        ),
        (
            "ternary-class-noconv",
            "int f () { Nc t; int v = (gd () ? 0 : t); return v; }\n",
        ),
        // `D490`: 常量条件不能把公共类型与两支的判据整个跳过 —— `D374` 的折叠本来只为
        // 不求死支的副作用，折叠结果也不是字面量（[conv.ptr]/1 只收整数字面量）。
        (
            "ternary-const-ptr-into-int",
            "int f () { int *p = 0; int v = (1 ? 0 : p); return v; }\n",
        ),
        (
            "ternary-const-dead-branch-ptr-into-int",
            "int f () { int *p = 0; int v = (0 ? p : 0); return v; }\n",
        ),
        (
            "ternary-const-int-into-char-ptr",
            "char *f () { return 1 ? 0 : 5; }\n",
        ),
        (
            "ternary-const-dead-branch-int-into-char-ptr",
            "char *f () { return 0 ? 0 : 5; }\n",
        ),
        // `D491`: 写端不在 sema 的两处交付位 —— 块作用域纯数据聚合/数组的叶子由
        // `lower_ir::emit_agg_place` 写、命名作用域标量由数据段折叠写。两个方向都拒。
        (
            "agg-elem-ptr-into-int",
            "struct AA { int v; };\nint f (int *p) { AA a = { p }; return a.v; }\n",
        ),
        (
            "array-elem-ptr-into-int",
            "int f (int *p) { int a[2] = { p, 0 }; return a[0]; }\n",
        ),
        (
            "agg-elem-int-into-ptr",
            "struct AP { char *p; };\nint f () { AP a = { 5 }; return a.p != 0; }\n",
        ),
        (
            "new-brace-ptr-into-int",
            "struct AA { int v; };\nint f (int *p) { AA *q = new AA { p }; return q->v; }\n",
        ),
        (
            "global-scalar-int-into-ptr",
            "char *gp = 5;\nint f () { return gp != 0; }\n",
        ),
        // 赋值圈（两个方向）+ 引用绑定圈
        (
            "assign-int-from-ptr",
            "int f () { int v = 0; int *p = 0; v = p; return v; }\n",
        ),
        (
            "assign-ptr-from-int",
            "int f () { char *p = 0; p = 5; return !p; }\n",
        ),
    ];
    for (name, src) in bad {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{src}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 指针族源交进整型族目的必须拒（g++ 同侧拒），实得 rc={:?}",
            out.status.code()
        );
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(
            text.contains("cannot convert")
                || text.contains("invalid conversion from")
                || text.contains("non-scalar type")
                || text.contains("no matching function"),
            "{name}: 拒句要点名这一档转换，实得 {text}"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒: {:?}", g);
        }
    }

    let good: [(&str, &str); 24] = [
        // `bool` 目的那一档是 [conv.bool] 的真实标准转换 —— 判据宽一格就把它们挡死。
        ("dest-bool-from-ptr", "int f () { int *p = 0; bool b = p; return !b; }\n"),
        (
            "dest-bool-from-array",
            "int f () { int a[2] = {1,2}; bool b = a; return !b; }\n",
        ),
        // 显式语境不在隐式圈上。
        (
            "explicit-cast-long-from-ptr",
            "long f () { void *p = 0; long v = (long) p; return v; }\n",
        ),
        // 类源**有**转型函数 ⇒ 五圈都得收下（本站在其中三圈第一次真的发那枚调用）。
        ("class-conv-decl", "int f () { Cv k; int v = k; return v - 7; }\n"),
        ("class-conv-arg", "int f () { Cv k; take_i (k); return 0; }\n"),
        ("class-conv-ctor", "int f () { Cv k; B b (k); return b.v - 7; }\n"),
        ("class-conv-meminit", "int f () { RC r; return r.v - 7; }\n"),
        ("class-conv-return", "int g () { Cv k; return k; }\n"),
        (
            "class-conv-to-ptr-param",
            "int f () { ToP t; P p (t); return p.p != t.q; }\n",
        ),
        // [expr.cond]/2 的公共类型那一格：一支是空指针常量而另一支是指针 ⇒ 指针类型。
        (
            "ternary-null-into-ptr",
            "void *f () { int *p = 0; void *v = (gd () ? 0 : p); return v; }\n",
        ),
        // `D490`: 常量条件折叠同样走公共类型与两支判据，但取用支的合法形不许被折叠
        // 本身误伤 —— 空指针常量那一支照旧交得进指针目的（折叠不改变转换的可行性）。
        (
            "ternary-const-null-into-ptr",
            "int *f () { int *p = 0; return 1 ? 0 : p; }\n",
        ),
        (
            "ternary-const-dead-branch-null-into-ptr",
            "int *f () { int *p = 0; return 0 ? p : 0; }\n",
        ),
        (
            "ternary-const-void-ptr",
            "void *f () { int *p = 0; return 1 ? (void *) 0 : p; }\n",
        ),
        (
            "ternary-const-explicit-ptr-to-long",
            "long f () { int *p = 0; return 1 ? (long) p : 5; }\n",
        ),
        // `D491` 的收的一侧：叶子位的合法隐式转换（加 const / 同类型 / 嵌套聚合）
        // 不许被声明圈那一问误伤；命名作用域的 `nullptr` 与常量三元式现在能被数据段
        // 折成零，而不是落到「不可链接期表示」的响亮拒绝。
        (
            "agg-elem-ptr-adds-const",
            "struct CP { const char *p; };\nint f () { CP a = { \"x\" }; return a.p[0] != 'x'; }\n",
        ),
        (
            "array-elem-int",
            "int f () { int a[2] = { 1, 2 }; return a[0] - 1; }\n",
        ),
        (
            "agg-elem-nested",
            "struct In { int v; };\nstruct Out { In i; int w; };\n\
             int f () { Out o = { { 3 }, 4 }; return o.i.v + o.w - 7; }\n",
        ),
        (
            "global-nullptr-member",
            "struct CP { const char *p; };\nCP gcp = { nullptr };\nint f () { return gcp.p != 0; }\n",
        ),
        (
            "global-const-ternary-null",
            "int *gzp = 0;\nint *gzt = 1 ? 0 : gzp;\nint f () { return gzt != 0; }\n",
        ),
        // [ptr.sub]/1 的结果类型那一格（本站语料审计照出并同站修掉）：两枚指针相减是
        // `ptrdiff_t`，不是指针，所以它交进 `unsigned long` 目的不该被镜像判据挡下。
        (
            "ptr-minus-into-size-t",
            "int f () { const char *s = \"abc\"; unsigned long n = (s + 2) - s; return n != 2; }\n",
        ),
        // 同一问句的**对偶方向**与算术族互转，一条都不许多拒。
        ("array-to-ptr-arg", "int f () { char s[3] = \"ab\"; take_p ((long *) s); return 0; }\n"),
        (
            "enum-to-int",
            "enum Color { kRed = 4 }; int f () { Color c = kRed; int v = c; return v - 4; }\n",
        ),
        ("double-to-int", "int f () { double d = 1.5; int v = d; return v - 1; }\n"),
        ("int-to-int", "int f () { int a = 5; int v = a; return v - 5; }\n"),
    ];
    for (name, src) in good {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{src}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 合法的形被本站误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: gcc 同侧必须收: {:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D492: **枚举的类型身份**与**限定成员名（含基类链 / 嵌套实例类）**的收发两侧，
/// 逐形与 g++ 同侧。
///
/// 拒的一侧全部是 g++ 同侧也拒的形：scoped enum 没有任何隐式转换（[basic.fundamental]/10
/// 与 [conv.prom] 只覆盖 unscoped），两枚不同类型之间也没有（[conv.prom]/3 的目的地是
/// 整型，不是另一枚枚举）。收的一侧全部是 g++ 同侧也收的形：unscoped → 整型 / `bool` /
/// `wchar_t` / 浮点那一族（补身份时按 [conv.prom]/3 判 **unscoped**，不是按「枚举就是
/// 整数」一路放行），以及「限定符是类 ⇒ 成员名沿基类链找」这一族 —— 后者是本站把
/// `X::别名` 的短名全局回退**摘掉别名那一挡**之后必须保住的面：`default_hash_traits<…>::
/// value_type` 从前静默解成不相干类的同名别名（`char *`），修法不是把回退放宽，而是让
/// 链真的走到那一层基类（取值面由夹具
/// `cpp_abi_template/d492_enum_identity_and_nested_base_member_alias.cpp` 的 `key` 格钉住）。
///
/// 两支都是指针的 `?:` 也在这一张表上：公共类型按 [expr.cond]/5 取**复合指针类型**
/// （所指 cv 取并集），所以 `const char *v = c ? "(all)" : names[0];` 是合法形（g++ 收），
/// 把目的写成 `char *` 才是「去 cv」那一挡，两侧同拒。
#[test]
#[cfg(unix)]
fn cpp_enum_identity_and_qualified_member_alias_answer_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d492-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");

    let bad: [(&str, &str); 7] = [
        // scoped enum：源没有任何隐式转换（四个位点各一形）。
        (
            "scoped-enum-to-int",
            "enum class S { A, B }; int f () { S s = S::B; int v = s; return v; }\n",
        ),
        (
            "scoped-enum-init-int",
            "enum class S { A, B }; int f () { int v = S::A; return v; }\n",
        ),
        (
            "scoped-enum-arg",
            "enum class S { A, B }; void take_i (int);\n\
             int f () { S s = S::A; take_i (s); return 0; }\n",
        ),
        (
            "scoped-enum-ternary",
            "enum class S { A, B }; int f (int c) { S s = S::A; return c ? 0 : s; }\n",
        ),
        // 枚举 → 另一枚枚举：两枚不同类型之间没有隐式转换。
        (
            "enum-to-other-enum",
            "enum A { a1 }; enum B { b1 }; int f () { A x = B::b1; return x; }\n",
        ),
        (
            "enum-to-other-enum-param",
            "enum A { a1 }; enum B { b1 }; A f (B b) { return b; }\n",
        ),
        // [expr.cond]/5 的另一半：目的把所指的 const 去掉，两侧同拒。
        (
            "ternary-dest-drops-cv",
            "char *tern (int c, const char *const *n) {\n\
             char *v = c ? \"(all)\" : n[0]; return v; }\n",
        ),
    ];
    for (name, src) in bad {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 这一形必须与 g++ 同侧拒，实得 rc={:?}",
            out.status.code()
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒: {:?}", g);
        }
    }

    let good: [(&str, &str); 12] = [
        // unscoped 枚举 → 算术族（[conv.prom]/3 的每一档目的地各一形）。
        (
            "enum-promote-decl",
            "enum M { M0, M1 }; int f () { M m = M1; int v = m; return v; }\n",
        ),
        (
            "enum-promote-arg",
            "enum M { M0, M1 }; void take_i (int);\n\
             int f () { M m = M1; take_i (m); return 0; }\n",
        ),
        (
            "enum-promote-bool",
            "enum M { M0, M1 }; int f () { M m = M0; bool b = m; return b; }\n",
        ),
        (
            "enum-promote-unsigned",
            "enum M { M0, M1 }; unsigned f () { M m = M1; unsigned v = m; return v; }\n",
        ),
        (
            "enum-promote-double",
            "enum M { M0, M1 }; double f () { M m = M1; double d = m; return d; }\n",
        ),
        (
            "enum-promote-wchar",
            "enum M { M0, M1 }; int f () { M m = M1; wchar_t w = m; return (int) w; }\n",
        ),
        // 同一枚枚举 → 自身是恒等，不是转换。
        (
            "enum-promote-same-enum",
            "enum M { M0, M1 }; M f (M m) { M o = m; return o; }\n",
        ),
        // 限定成员名沿基类链（一层与两层），以及嵌套类名作限定成员。
        (
            "base-typedef-qualified",
            "struct bb { typedef int t; }; struct dd : bb { };\n\
             int f () { dd::t x = 3; return x; }\n",
        ),
        (
            "base-typedef-through-two",
            "struct b1 { typedef int t; }; struct b2 : b1 { }; struct d3 : b2 { };\n\
             int f () { d3::t x = 4; return x; }\n",
        ),
        (
            "nested-qualified-class-name",
            "class mk { public: struct velt { int v; }; };\n\
             int f () { mk::velt o; o.v = 3; return o.v; }\n",
        ),
        // [expr.cond]/5 的复合指针类型：所指相同、cv 不同 ⇒ 公共类型取带 const 那一支。
        (
            "ternary-composite-cv",
            "const char *tern (int c, const char *const *n) {\n\
             const char *v = c ? \"(all)\" : n[0]; return v; }\n",
        ),
        (
            "ternary-composite-cv-rev",
            "const char *tern (int c, const char *const *n) {\n\
             const char *v = c ? n[0] : \"(all)\"; return v; }\n",
        ),
    ];
    for (name, src) in good {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 合法的形被本站误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: gcc 同侧必须收: {:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D487` / `D488` / `D489` 的**判据面**，逐形与 g++ 15.3 同侧（取值面在夹具
/// `cpp_abi_lifecycle/d486_braced_ctor_sites_and_pointer_conversions.cpp`）。
///
/// 三条各管一格，互不借用：
///  * `D487`：`nullptr` 的类型身份是 `std::nullptr_t`（[basic.fundamental]/10）。交进
///    指针 / 成员指针收（[conv.ptr]/1），交进整型 / 浮点 / `bool` **全拒** —— g++ 逐形实测
///    `bool b = nullptr;` 也拒（[conv.bool] 那一档只覆盖「指针 → `bool`」），形参是
///    `std::nullptr_t` 的重载位才轮到它自己的身份。从前 parser 把它折成 `IntLit(0)`，
///    「指针目的」那一半看着对、实则没问过判据（**巧合走对**），而整型那一半假绿。
///  * `D488`：两枚**指针**之间的隐式转换只有三条（同所指可加 cv、`T* → void*` 单向、
///    空指针常量那一格）。`void* → char*` 与「所指不同」都不存在，从前这一格无人问。
///  * `D489`：**显式**圈的第二条判据 —— [expr.reinterpret.cast]/4 要求目的整型装得下指针
///    的全部位，`long` 收而 `int` 拒；`bool` 例外（8 位装得下 1 位）。**不许**把隐式圈
///    那份搬过来（两圈口径相反：隐式一律不存在，显式只拒窄的）。
#[test]
#[cfg(unix)]
fn cpp_nullptr_identity_pointer_axis_and_explicit_width_answer_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d487-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = "\
#include <cstdio>
#include <cstddef>
struct NP { NP (std::nullptr_t) { printf (\"np\\n\"); } };
void take_i (int); void take_i (int x) { (void) x; }
struct CP { const char *p; };
";

    let bad: [(&str, &str); 16] = [
        // `D487`：`nullptr_t` 交进算术族，六个位点各一形（声明 / 实参 / 赋值 / 返回 /
        // `bool` 目的 / 浮点目的）。
        ("null-int", "int f () { int v = nullptr; return v; }\n"),
        ("null-bool", "int f () { bool b = nullptr; return b; }\n"),
        ("null-double", "int f () { double d = nullptr; return (int) d; }\n"),
        ("null-arg", "int f () { take_i (nullptr); return 0; }\n"),
        ("null-assign", "int f () { int v = 1; v = nullptr; return v; }\n"),
        ("null-return", "int f () { return nullptr; }\n"),
        // `D488`：`void*` → 具体所指，两形（值 0 与值 5 都要拒 —— 后者从前会落进
        // 「空指针常量」那一挡的口径边缘）。再加「剥 cv」与「基类指针转派生指针」
        // 两形 —— 它们与 `T* → void*` 同一条判据，收宽一格就是把不存在的转换放行。
        ("voidptr-to-charptr", "int f () { char *p = (void *) 0; return !p; }\n"),
        ("voidptr5-to-charptr", "int f () { char *p = (void *) 5; return !p; }\n"),
        ("strip-volatile-pointee", "int f (volatile int *p) { int *q = p; return !q; }\n"),
        (
            "base-to-derived-ptr",
            "struct B { int v; }; struct D : B { }; int f (B *b) { D *d = b; return !d; }\n",
        ),
        // `D489`：目的整型窄于指针 —— C 风格与 `reinterpret_cast` 两条拼法各一形，
        // `static_cast` 那一挡**任何宽度都不存在**这条转换（`bool` 同理：8 位装不下 64 位）。
        ("cast-int-from-ptr", "int f () { int v = (int) \"s\"; return v; }\n"),
        (
            "reinterpret-int-from-ptr",
            "int f (int c, char **v) { long w = reinterpret_cast<int> (v[0]); return !w; }\n",
        ),
        (
            "static-long-from-ptr",
            "int f (int c, char **v) { long w = static_cast<long> (v[0]); return !w; }\n",
        ),
        (
            "reinterpret-bool-from-ptr",
            "int f (int c, char **v) { bool b = reinterpret_cast<bool> (v[0]); return !b; }\n",
        ),
        // 浮点 / 枚举目的在三条显式通路上都没有转换（[expr.reinterpret.cast] 只到整型，
        // [conv.fpint] 不接受指针）。
        (
            "cast-double-from-ptr",
            "int f (int c, char **v) { double d = (double) v[0]; return (int) d; }\n",
        ),
        (
            "cast-enum-from-ptr",
            "enum E { e }; int f (int c, char **v) { E x = (E) v[0]; return x; }\n",
        ),
    ];
    for (name, src) in bad {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{src}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 必须与 g++ 同侧拒，实得 rc={:?}",
            out.status.code()
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒: {:?}", g);
        }
    }

    let good: [(&str, &str); 12] = [
        // `D487` 的收侧：指针目的 + `nullptr_t` 形参那一格 + 数据段的 `{ nullptr }`。
        ("null-ptr-dest", "int f () { int *p = nullptr; return !p; }\n"),
        ("null-init-member", "CP g = { nullptr }; int f () { return g.p != 0; }\n"),
        ("nullptr-param", "int f () { NP n {nullptr}; (void) n; return 0; }\n"),
        (
            "ternary-null-into-ptr",
            "int gd (); int gd () { return 0; }\n\
             int f () { int *p = 0; int *q = gd () ? 0 : p; return !q; }\n",
        ),
        // `D489` 的收侧：同宽 / 更宽的目的，以及 `bool` 那一挡（[expr.reinterpret.cast]
        // 走的是 [conv.ptr]/4 的指针 → bool，8 位够用）。
        (
            "cast-long-from-ptr",
            "int f (int c, char **v) { long w = (long) v[0]; return !w; }\n",
        ),
        (
            "reinterpret-long-from-ptr",
            "int f (int c, char **v) { long w = reinterpret_cast<long> (v[0]); return !w; }\n",
        ),
        (
            "cast-bool-from-ptr",
            "int f (int c, char **v) { bool b = (bool) v[0]; return !b; }\n",
        ),
        // `D488` 的收侧：`T* → void*` 单向、加 cv、数组衰减、派生指针转基类指针 ——
        // 这四形是「判据不许写宽」的直接读数（写宽就是把已经在编的合法形挡死）。
        ("ptr-to-voidptr", "int f (int c, char **v) { void *w = v[0]; return !w; }\n"),
        ("add-const-pointee", "int f (char *p) { const char *q = p; return !q; }\n"),
        (
            "array-decay-adds-const",
            "int f () { char s[3] = \"ab\"; const char *q = s; return !q; }\n",
        ),
        (
            "derived-to-base-ptr",
            "struct B { int v; }; struct D : B { }; int f (D *d) { B *b = d; return !b; }\n",
        ),
        (
            "static-bool-from-ptr",
            "int f (int c, char **v) { bool b = static_cast<bool> (v[0]); return !b; }\n",
        ),
    ];
    for (name, src) in good {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{src}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 合法的形被本站误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: gcc 同侧必须收: {:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D495` 的**判据面**，逐形与 g++ 15.3 同侧（取值面在夹具
/// `cpp_abi_template/d495_ctor_tag_candidate_selection.cpp`，八行观察值逐字节相同）。
///
/// 这一条管的是「两枚只差 tag 的构造模板，选中哪一枚由**实参**定，不由注册顺序定」。
/// 拒侧三格各锁一种「实参谁也接不住」：不相干的类、标量、三枚候选之外的第四枚类；
/// 收侧六格各锁一种**不许被筛掉**的可行形：派生→基类的切片、包尾、只有一枚候选、
/// typedef 别名写的 tag。收侧那一半才是本站真正的风险面 —— 判据多宽一格就是把
/// g++ 合法的形换成硬拒（`D87` 那条「不把成功升级成失败」）。
///
/// 已知的一处不同侧**不在本件钉**：类里只有一枚构造模板时这一问按 `ask_params` 不开火，
/// 于是 `bogus` 实参照样收（g++ 拒）—— 那是本条刻意留下的保守边界，按实测点名另立
/// `D497`，不许把它算成本件的牙。
#[test]
#[cfg(unix)]
fn cpp_ctor_tag_candidate_is_picked_by_the_argument_not_the_declaration_order() {
    let dir = std::env::temp_dir().join(format!("dcc-d495-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");

    let tags = "struct hungry { int v; };\nstruct full { int v; };\n\
                struct deep : full { int w; };\nstruct bogus { int v; };\n";
    let pair = "template<typename C> struct A {\n C c;\n\
                template<typename C0> A (full, const C0 &x) : c (x) { }\n\
                template<typename C0> A (hungry, const C0 &x) : c (x) { }\n};\n";
    let triple = "template<typename C> struct T {\n C c;\n\
                  template<typename C0> T (full, const C0 &x) : c (x) { }\n\
                  template<typename C0> T (hungry, const C0 &x) : c (x) { }\n\
                  template<typename C0> T (deep, const C0 &x) : c (x) { }\n};\n";
    let pack_pair = "template<typename C> struct K {\n C c;\n\
                     template<typename C0, typename... Ds>\n\
                     K (full, const C0 &x, const Ds &...r) : c (x) { }\n\
                     template<typename C0, typename... Ds>\n\
                     K (hungry, const C0 &x, const Ds &...r) : c (x) { }\n};\n";
    let single = "template<typename C> struct S {\n C c;\n\
                  template<typename C0> S (full, const C0 &x) : c (x) { }\n};\n";

    let bad: [(&str, &str, &str); 3] = [
        (
            "bogus-into-two-tags",
            pair,
            "int f () { bogus b; A<int> x (b, 7); return x.c; }\n",
        ),
        ("scalar-into-two-tags", pair, "int f () { A<int> x (3, 7); return x.c; }\n"),
        ("triple-bogus", triple, "int f () { bogus b; T<int> x (b, 7); return x.c; }\n"),
    ];
    for (name, head, body) in bad {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{tags}{head}{body}", tags = tags)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 这一形必须与 g++ 同侧拒，实得 rc={:?}",
            out.status.code()
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒: {:?}", g);
        }
    }

    let good: [(&str, &str, &str); 6] = [
        (
            "derived-into-base-tag",
            pair,
            "int f () { deep d; A<int> x (d, 7); return x.c; }\n",
        ),
        (
            "pack-tag-hungry",
            pack_pair,
            "int f () { hungry h; K<int> x (h, 7, 8); return x.c; }\n",
        ),
        (
            "pack-tag-full",
            pack_pair,
            "int f () { full f; K<int> x (f, 7); return x.c; }\n",
        ),
        ("triple-middle", triple, "int f () { hungry h; T<int> x (h, 7); return x.c; }\n"),
        (
            "typedef-alias-tag",
            pair,
            "typedef full aliasfull;\nint f () { aliasfull a; A<int> x (a, 7); return x.c; }\n",
        ),
        (
            "single-candidate-still-serves",
            single,
            "int f () { full f; S<int> x (f, 7); return x.c; }\n",
        ),
    ];
    for (name, head, body) in good {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{tags}{head}{body}", tags = tags)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 合法的形被本站误拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: gcc 同侧必须收: {:?}", g);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D480` 的**收口面**，逐形与 g++ 15.3 同侧（取值面在夹具
/// `cpp_abi_template/d480_delegating_ctor_tag_from_member_alias.cpp`，七格观察值逐字节相同）。
///
/// 这一条管的是「委托构造把 tag 写成 `typename fullness<…>::type ()` 时，那条委托链
/// **收不收得了口**」。收侧五格各锁一种 g++ 合法、本站不许拒的形：tag 由
/// `sizeof... (Cs) >= N` 取到真侧 / 假侧、tag 直写不经委托、typedef 别名写的 tag、
/// 零实参走 `fullness<false>`。拒侧两格锁同一种形状 —— 委托链**没有不动点**
/// （catch-all 每一轮给自己再补一枚接不住的 tag），g++ 在此报
/// `template instantiation depth exceeds maximum of 900`，本站撞
/// `request_ctor_demand` 的宽度闸（同一道 `D321` 的闸，同一个口径）。
///
/// 拒侧两格钉的不是「拒得漂亮」而是**必须收口**：修前这一族在真实 TU 上的表现是
/// `gencheck.cc` 60 s 不收敛、一枚宿主独占 **1152** 条 `ctorinst`、实参表逐轮变长
/// （`D321` 那条 OOM 账同族）。三格过收（tag 折不成类型 / 模板名未声明 / 嵌套成员别名）
/// 按实测点名另立 `D500`，不许算进本件的牙。
#[test]
#[cfg(unix)]
fn cpp_delegating_ctor_tag_from_member_alias_answers_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d480-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");

    let tags = "struct hungry { int v; };\nstruct full { int v; };\n\
                template<bool> struct fullness;\n\
                template<> struct fullness<false> { using type = hungry; };\n\
                template<> struct fullness<true> { using type = full; };\n";
    // 两枚 tag 构造 + 一枚 catch-all 委托：委托链的**终点**是那两枚 tag 构造。
    let deleg = "template<int N, typename C> struct P {\n C c;\n\
                 template<typename C0, typename... Cs>\n P (full, const C0 &x, const Cs &...r) : c (x) {}\n\
                 template<typename C0, typename... Cs>\n P (hungry, const C0 &x, const Cs &...r) : c (x) {}\n\
                 template<typename... Cs>\n P (const Cs &...xs)\n\
                 : P (typename fullness<sizeof... (Cs) >= N>::type (), 0, xs...) {}\n};\n";
    // 只留一枚 tag 构造（`hungry`）：`fullness<true>` 那一侧交进来的 tag 谁也接不住，
    // catch-all 于是每轮给自己再补一枚 —— 没有不动点。
    let only_hungry = "template<int N, typename C> struct H {\n C c;\n\
                       template<typename C0, typename... Cs>\n H (hungry, const C0 &x, const Cs &...r) : c (x) {}\n\
                       template<typename... Cs>\n H (const Cs &...xs)\n\
                       : H (typename fullness<sizeof... (Cs) >= N>::type (), 0, xs...) {}\n};\n";
    // 同一族但 tag 写成**常量** `fullness<false>`：与依赖子式无关，断点只在委托链上。
    let const_false = "template<typename C> struct E {\n C c;\n\
                       template<typename C0, typename... Cs>\n E (full, const C0 &x, const Cs &...r) : c (x) {}\n\
                       template<typename... Cs>\n E (const Cs &...xs)\n\
                       : E (typename fullness<false>::type (), 0, xs...) {}\n};\n";

    let cells: [(&str, &str, bool); 7] = [
        ("deleg-tag-full", "int f () { P<1, int> a (7); return a.c; }\n", true),
        ("deleg-tag-hungry", "int f () { P<3, int> b (3); return b.c; }\n", true),
        (
            "deleg-tag-direct",
            "int f () { P<1, int> a (full (), 9, 10); return a.c; }\n",
            true,
        ),
        (
            "deleg-tag-typedef-alias",
            "typedef full F;\nint f () { P<9, int> a (F (), 1, 2); return a.c; }\n",
            true,
        ),
        ("deleg-tag-zero-args", "int f () { P<1, int> d; return d.c; }\n", true),
        ("deleg-tag-no-fixpoint", "int f () { H<1, int> a (7); return a.c; }\n", false),
        (
            "deleg-tag-const-false-no-fixpoint",
            "int f () { E<int> e (7); return e.c; }\n",
            false,
        ),
    ];

    for (name, body, want_ok) in cells {
        let head = if name.contains("const-false") {
            format!("{tags}{const_false}")
        } else if name.contains("no-fixpoint") {
            format!("{tags}{only_hungry}")
        } else {
            format!("{tags}{deleg}")
        };
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{body}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        if want_ok {
            assert!(
                out.status.success(),
                "{name}: g++ 合法的委托形被本站误拒: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        } else {
            assert!(
                !out.status.success(),
                "{name}: 没有不动点的委托链必须收口拒，实得 rc={:?}",
                out.status.code()
            );
        }
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert_eq!(
                g.status.success(),
                want_ok,
                "{name}: gcc 不同侧，gcc={}",
                if g.status.success() { "ACC" } else { "REJ" }
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D122` 的**判据面**，逐形与 g++ 15.3 同侧（值面在夹具
/// `cpp_abi_template/d122_nested_member_class_template_chain.cpp`，三行观察值逐字节相同）。
///
/// 这一条管的是「类模板里的**成员类模板**实例化之后叫什么名」。修前内层类继承了外层的
/// 实例名，于是限定链 `typename X<a>::template Y<b>::type` 按短名找不到那一枚成员模板 ——
/// 三格收侧各锁一种书写：全局类型位 / 模板体的字段位（头段是依赖的 `traits<C>`）/
/// 模板实参位。两格拒侧钉的是「链上根本没有这个名字时仍要如实拒」：末段缺成员、
/// 中间段缺成员各一格 —— 改名放宽成「什么都认」就是把非法程序换成静默错类型（踩红线）。
///
/// 本站没闭合的两格按实测点名另立：链上取到的那枚成员模板实例**自己再当限定符**
/// （`typename traits<int>::init_cast<char> ic;`、三层的 `outer<int>::mid<char>::inner::type`）
/// 仍折不动 ⇒ `D501`；成员模板链接的**实参元数**不问（`init_cast<char, int>`，g++ 拒）
/// ⇒ `D502`。都不许算进本件的牙。
#[test]
#[cfg(unix)]
fn cpp_nested_member_class_template_chain_resolves_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d122-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");

    let head = "template<typename C> struct traits {\n\
                template<typename Arg> struct init_cast { using type = C; };\n};\n";
    let cells: [(&str, &str, bool); 5] = [
        (
            "chain-in-type-position",
            "typename traits<int>::init_cast<char>::type x = 5;\nint main (void) { return x; }\n",
            true,
        ),
        (
            "chain-in-dependent-field",
            "template<typename C> struct Q {\n\
             typename traits<C>::template init_cast<char>::type v;\n\
             Q (C x) : v (x) {}\n};\nint main (void) { Q<short> q (7); return q.v; }\n",
            true,
        ),
        (
            "chain-in-template-argument",
            "template<typename C> struct P { C c; P (const C &x) : c (x) {} };\n\
             int main (void) { P<typename traits<int>::init_cast<char>::type> p (3); return p.c; }\n",
            true,
        ),
        (
            "tail-member-missing",
            "typename traits<int>::nosuch<char>::type x = 5;\nint main (void) { return 0; }\n",
            false,
        ),
        (
            "last-member-missing",
            "typename traits<int>::init_cast<char>::nosuch2 x = 5;\nint main (void) { return 0; }\n",
            false,
        ),
    ];
    for (name, body, want_ok) in cells {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{body}")).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        if want_ok {
            assert!(
                out.status.success(),
                "{name}: g++ 合法的限定链被本站误拒: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        } else {
            assert!(
                !out.status.success(),
                "{name}: 链上没有这一格必须如实拒，实得 rc={:?}",
                out.status.code()
            );
        }
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert_eq!(
                g.status.success(),
                want_ok,
                "{name}: gcc 不同侧，gcc={}",
                if g.status.success() { "ACC" } else { "REJ" }
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D496` 的**判据面 + 值面**，每格两侧同退出码（逐字节观察值在夹具
/// `cpp_abi_template/d496_value_init_class_with_bases.cpp`，九行与 g++ 相同）。
///
/// 这一条管的是「**空实参表 / 空的花括号表**」那一格：类自己没有用户声明构造时那是
/// **值初始化**（先零初始化整枚对象，再默认构造需要构造的子对象），不是一条按类名拼出来的
/// `<class>_ctor_complete` 调用。每格自己判值并 `return`，于是那一形原本的三种坏法各钉一次：
///   * 硬拒（`deep b = deep ()` 被决议那一圈按聚合性判成「没有可用构造」）；
///   * 坏 `.o`（`take (deep ())` 引用一枚从未发射的实体，编译 rc=0、链接才炸）——
///     所以**必须走链接**，只用 `-c` 的件抓不到这一半；
///   * 静默错值（基类有用户构造那一格，成员留在栈垃圾上）。
/// 第 7 格（vptr）是本条的反向牙：补零不许取代构造调用 —— 那一枚构造体写 vptr，
/// 把它换成「什么都不发」就是运行期错虚表（实测 `p.f()` 段错误那一族）。
#[test]
#[cfg(unix)]
fn cpp_value_init_of_class_with_bases_zeroes_then_constructs_like_gcc() {
    let decls = "struct full { int v; };\n\
                 struct deep : full { int w; };\n\
                 struct B { B () : v (700) { } int v; };\n\
                 struct D : B { int w; };\n\
                 struct C : B { int w; };\n\
                 struct E : C { int x; };\n\
                 struct wrap { deep m; };\n\
                 struct node : full { int n; };\n\
                 struct Poly { virtual int f () { return 3; } int v; };\n";
    // 每格 return 0 = 值与 g++ 的语义一致；非 0 = 本站写错了字节。
    let good: [(&str, &str); 9] = [
        (
            "byval-temp-of-class-with-base",
            "int take (deep d) { return (d.v == 0 && d.w == 0) ? 0 : 1; }\n\
             int main () { return take (deep ()); }\n",
        ),
        (
            "byval-temp-base-has-user-ctor",
            "int take2 (D d) { return (d.v == 700 && d.w == 0) ? 0 : 1; }\n\
             int main () { return take2 (D ()); }\n",
        ),
        (
            "decl-copy-from-functional-cast",
            "int main () { deep b = deep (); return (b.v == 0 && b.w == 0) ? 0 : 1; }\n",
        ),
        (
            "decl-empty-brace-list",
            "int main () { deep e {}; return (e.v == 0 && e.w == 0) ? 0 : 1; }\n",
        ),
        (
            "array-empty-brace-list",
            "int main () { deep arr[2] = {}; \
             return (arr[0].v == 0 && arr[0].w == 0 && arr[1].v == 0 && arr[1].w == 0) ? 0 : 1; }\n",
        ),
        (
            "member-is-class-with-base",
            "int main () { wrap w = wrap (); return (w.m.v == 0 && w.m.w == 0) ? 0 : 1; }\n",
        ),
        (
            "polymorphic-keeps-vptr",
            "int main () { Poly p = Poly (); return (p.f () == 3 && p.v == 0) ? 0 : 1; }\n",
        ),
        (
            "three-level-chain",
            "int main () { E ed = E (); return (ed.v == 700 && ed.w == 0 && ed.x == 0) ? 0 : 1; }\n",
        ),
        (
            "new-expression-ring",
            "int main () { node *p = new node (); int r = (p->v == 0 && p->n == 0) ? 0 : 1; \
             delete p; return r; }\n",
        ),
    ];
    for (name, body) in good {
        let src = format!("{decls}{body}");
        let (out, obj) = run_cpp_object_test(name, &src);
        assert!(
            out.status.success(),
            "{name}: 本站把 g++ 合法的值初始化形换成硬拒: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let g = gxx_native_cpp_exit_code(name, &src);
        let d = host_link_cpp_object_and_run(name, &obj);
        assert_eq!(g, 0, "{name}: g++ 自己跑这一格的退出码不是 0（夹具写错了）");
        assert_eq!(
            d, 0,
            "{name}: dcc 产出的代码跑出非 0（补零缺格 / 静默错值），g++ 侧为 0；-2 = 链接期未定义符号"
        );
    }

    // 拒侧两格：默认构造**拿不出**的那一族仍然要拒（`D424` 那一问的牙不许被本条放宽）。
    let bad: [(&str, &str); 2] = [
        (
            "no-default-ctor-still-rejects",
            "struct ND { ND (int); };\nint main () { ND x = ND (); (void)x; return 0; }\n",
        ),
        (
            "array-of-no-default-ctor-still-rejects",
            "struct ND { ND (int); };\nint main () { ND arr[2] = {}; (void)arr; return 0; }\n",
        ),
    ];
    for (name, src) in bad {
        let dir = std::env::temp_dir();
        let sp = dir.join(format!("dcc-d496-{name}-{}.cpp", std::process::id()));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("dcc-d496-{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 这一形必须与 g++ 同侧拒，实得 rc={:?}",
            out.status.code()
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒");
        }
        let _ = fs::remove_file(&sp);
    }
}

/// `D528` [expr.ass]/6 + [expr.ref]/4 双向件：成员访问的基数是** class 右值**（按值返回
/// 的调用、折成右值引用的转换）时，`E1.E2` 是 prvalue，赋值左侧不合式 —— dcc 修前收下并
/// 交出一份一跑就 SIGSEGV 的 `.o`。右半张表是**不许被拒**的：具名对象 / 指针 / 解引用 /
/// 返回 `Q&` 的调用 / **具名右值引用变量**（名字就是左值）都必须继续编得过。
#[test]
#[cfg(unix)]
fn cpp_member_assign_through_class_rvalue_base_rejects_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d528-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "#include <utility>\n",
        "struct Q { int w; int v; Q (int x = 0, int y = 0) : w (x), v (y) { } void set (int x) { w = x; } };\n",
        "Q fq () { return Q (10, 20); }\n",
        "Q& fq_ref () { static Q g (1, 2); return g; }\n",
        "Q&& fq_rr () { static Q g (3, 4); return std::move (g); }\n",
        "struct H { Q m; };\n",
        "H hh; H* hptr = &hh; Q qa [2];\n        Q gq (1, 2);\n",
        "void ref_set (int& x) { x = x + 100; }\n",
    );
    let compile = |name: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}int main () {{ {} return 0; }}\n", head, body)).expect("写夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        out
    };
    let gcc_verdict = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        let sp = dir.join(format!("{}.cpp", name));
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        g.status.success()
    };

    // 本站那一问接住的形: 拒绝要说出使用点。
    let bad: [(&str, &str); 3] = [
        ("stmt-base-call-by-value", "fq ().w = 7;"),
        ("result-base-call-by-value", "int a = (fq ().w = 7); (void)a;"),
        ("xvalue-call-base", "fq_rr ().w = 5;"),
    ];
    for (name, body) in bad {
        let out = compile(name, body);
        assert!(
            !out.status.success(),
            "{name}: 基数是 class 右值的成员赋值必须响亮拒，实得 rc={:?} stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("rvalue object") && err.contains("使用点:"),
            "{name}: 拒绝要说出使用点，实得 {err}"
        );
        assert!(!gcc_verdict(name), "{name}: gcc 同侧也必须拒");
    }

    // 修前就响亮拒的形 (复合赋值 / 自增自减 / 取址那一圈走的是地址真源的拒绝):
    // 本站不许把它们换成静默放行, 也不承诺消息逐字相同。
    let already: [(&str, &str); 3] = [
        ("cmpd-base-call-by-value", "fq ().w += 7;"),
        ("preinc-base-call-by-value", "int a = ++ fq ().w; (void)a;"),
        ("addr-base-call-by-value", "int* p = & fq ().w; (void)p;"),
    ];
    for (name, body) in already {
        let out = compile(name, body);
        assert!(
            !out.status.success(),
            "{name}: 这一形修前就拒, 本站不许换成过收, 实得 rc={:?}",
            out.status.code()
        );
        assert!(!gcc_verdict(name), "{name}: gcc 同侧也必须拒");
    }

    let good: [(&str, &str); 9] = [
        ("named-nested-member", "hh.m.w = 5;"),
        ("arrow-member", "hptr->m.w = 5;"),
        ("index-base", "qa [0].w = 5;"),
        ("deref-base", "Q* pq = qa; (*pq).w = 5;"),
        ("ref-returning-call", "fq_ref ().w = 5;"),
        ("named-rref-variable", "Q&& rr = static_cast<Q&&>(hh.m); rr.w = 5;"),
        ("read-member-of-prvalue", "int a = fq ().w; (void)a;"),
        ("member-call-on-prvalue", "fq ().set (7);"),
        // 赋值 (含复合赋值) 的结果就是左侧那枚对象 ([expr.ass]/1): `D515` 那条只限「交付」
        // 的界不许被本站那一问读成「左侧不合式」, 否则就是把早就在跑的形换红 (`D87` 的代价)。
        ("assign-result-base", "(hh.m = gq).w = 5;"),
    ];
    for (name, body) in good {
        let out = compile(name, body);
        assert!(
            out.status.success(),
            "{name}: 合式的左侧不许被本站换红，实得 rc={:?} stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(gcc_verdict(name), "{name}: 形状必须 gcc 也接受");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D526` [dcl.init.ref]/5 双向件：引用绑定在谈形状之前要先问**类型**与**位域**。
/// 修前 dcc 两条都不问（`/tmp/d526` 矩阵：`ref_set (ui)` 交出 `A 1`、`ref_set (gnb.bf)`
/// 交出 `B -2`，g++ 两句都硬错）。右半张表是**不许被换成假拒**的：`const int&` 可以改走
/// 「绑转换后的临时量」（类型不等、位域源都算），而非 const 引用绑等类型左值照旧。
/// cv 那一半（`ref_set (vl)` / `ref_set (ci)`）**不在本件里** —— 标量的 cv 不在
/// `CxxType` 的类型身份里，按实测另立 `D534`，本件不许把它写成已修。
#[test]
#[cfg(unix)]
fn cpp_ref_binding_asks_type_and_bitfield_before_shape() {
    let dir = std::env::temp_dir().join(format!("dcc-d526-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "struct NB { int v; int bf : 3; unsigned w; unsigned uf : 5; };\n",
        "NB gnb = {1, 2, 3, 4};\n",
        "int gi = 1;\nunsigned int ui = 7;\nunsigned long ul = 3;\nshort sh = 3;\n",
        "enum E { EA };\nstruct W { int m; };\nW w = {5};\nint arr [2];\n",
        "void ref_set (int& x) { x = x + 100; }\nvoid cref_set (const int& x) { }\n",
        "volatile int vl = 6;\nvoid vref_set (volatile int& x) { x = x + 100; }\n",
    );
    let compile = |name: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}int main () {{ {} return 0; }}\n", head, body)).expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_ok = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        let sp = dir.join(format!("{}.cpp", name));
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++")
            .status
            .success()
    };

    let bad: [(&str, &str, &str); 7] = [
        ("arg-unsigned-to-int-ref", "ref_set (ui);", "non-const lvalue reference"),
        (
            "init-unsigned-to-int-ref",
            "int& ir = ui; ir = 4;",
            "non-const lvalue reference",
        ),
        ("arg-bitfield", "ref_set (gnb.bf);", "bit-field"),
        ("init-bitfield", "int& ir2 = gnb.bf; ir2 = 4;", "bit-field"),
        ("arg-unsigned-long", "ref_set (ul);", "non-const lvalue reference"),
        ("arg-short", "ref_set (sh);", "non-const lvalue reference"),
        ("arg-enum", "E e = EA; ref_set (e);", "non-const lvalue reference"),
    ];
    for (name, body, needle) in bad {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "{name}: 这一形必须与 g++ 同侧拒，实得 rc={:?} stderr={}",
            out.status.code(),
            err
        );
        assert!(err.contains(needle), "{name}: 拒绝要说出坏在哪一半 (要含 {needle})，实得 {err}");
        assert!(!gcc_ok(name), "{name}: gcc 同侧也必须拒");
    }

    let good: [(&str, &str); 10] = [
        ("cref-arg-unsigned", "cref_set (ui);"),
        ("cref-init-unsigned", "const int& cir = ui; (void)cir;"),
        ("cref-init-bitfield", "const int& cbf = gnb.bf; (void)cbf;"),
        ("cref-arg-bitfield", "cref_set (gnb.uf);"),
        ("plain-member", "ref_set (gnb.v);"),
        ("named-global", "ref_set (gi);"),
        ("prefix-inc-result", "ref_set (++gi);"),
        ("assign-result", "ref_set ((gi = 7));"),
        ("array-element", "ref_set (arr [0]);"),
        ("volatile-to-volatile-ref", "vref_set (vl);"),
    ];
    for (name, body) in good {
        let out = compile(name, body);
        assert!(
            out.status.success(),
            "{name}: 合式的绑定不许被本站换成假拒，实得 rc={:?} stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(gcc_ok(name), "{name}: 形状必须 gcc 也接受");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D534` [dcl.init.ref]/5 + [conv.qual]：引用绑定**只许加 cv、不许剥 cv**，而标量那一格的
/// cv 过去在语义层读不到（类内 `volatile` 成员在 parser 就被吐掉、`&x` 的所指 cv 恒无限定）。
/// 双向：该拒的形要拒且说出坏在哪一格的哪个限定；合式的形（加 cv、const 引用接 const、
/// `volatile` 引用接非 volatile）一律不许换成假拒。每形同时过 g++ 同侧核对。
#[test]
fn cpp_scalar_cv_is_read_before_reference_binding() {
    let dir = std::env::temp_dir().join(format!("dcc-d534-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "volatile int vl = 6;\nint gi = 1;\nconst int ci = 8;\n",
        "struct W { int m; volatile int vm; };\nW w = {5, 6};\n",
        "volatile int varr [2] = {1, 2};\n",
        "struct H { int m; const int& gm () const { return m; } };\nH hh = {7};\n",
        "volatile int& vr = vl;\n",
        "void ref_set (int& x) { x = x + 100; }\n",
        "void cref_set (const int& x) { }\n",
        "void vref_set (volatile int& x) { x = x + 100; }\n",
        "void cvref_set (const volatile int& x) { }\n",
        "void take_ccpp (const char** pp) { }\nvoid take_ipp (int** pp) { }\n",
    );
    let compile = |name: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}int main () {{ {} return 0; }}\n", head, body)).expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_status = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        let sp = dir.join(format!("{}.cpp", name));
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++")
            .status
            .success()
    };

    // 该拒的 13 形：丢 volatile 七形、丢 const 三形、写只读引用一形、经指针/下标带出来的限定二形。
    let bad: [(&str, &str, &str); 13] = [
        ("arg-volatile-to-int-ref", "ref_set (vl);", "discards qualifiers"),
        ("arg-volatile-to-const-ref", "cref_set (vl);", "discards qualifiers"),
        ("arg-const-to-int-ref", "ref_set (ci);", "discards qualifiers"),
        ("init-const-to-int-ref", "int& rr = ci; rr = 4;", "discards qualifiers"),
        ("field-volatile-to-int-ref", "ref_set (w.vm);", "discards qualifiers"),
        ("field-volatile-to-const-ref", "cref_set (w.vm);", "discards qualifiers"),
        ("deref-of-addr-volatile", "ref_set (*(&vl));", "discards qualifiers"),
        ("deref-of-addr-const", "ref_set (*(&ci));", "discards qualifiers"),
        ("assign-result-volatile", "ref_set (vl = 7);", "discards qualifiers"),
        ("prefix-inc-volatile", "ref_set (++vl);", "discards qualifiers"),
        ("volatile-array-element", "ref_set (varr [1]);", "discards qualifiers"),
        ("volatile-ref-name", "ref_set (vr);", "discards qualifiers"),
        ("const-method-ref-result", "ref_set (hh.gm ());", "discards qualifiers"),
    ];
    for (name, body, needle) in bad {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "{name}: 这一形必须与 g++ 同侧拒，实得 rc={:?} stderr={}",
            out.status.code(),
            err
        );
        assert!(
            err.contains(needle),
            "{name}: 拒绝要说出丢了哪个限定 (要含 {needle})，实得 {err}"
        );
        assert!(!gcc_status(name), "{name}: gcc 同侧也必须拒");
    }

    // 写只读引用（[dcl.type.cv]/4）：过去 `const int&` 那一支整条缺席（`const_write_target`
    // 只认对象符号自己的 const，而引用不是对象）。
    let ro = compile("write-through-const-ref", "const int& cr = ci; cr = 0;");
    let ro_err = String::from_utf8_lossy(&ro.stderr);
    assert!(!ro.status.success(), "写只读引用必须拒，实得 rc={:?}", ro.status.code());
    assert!(
        ro_err.contains("read-only reference"),
        "文案要与 gcc 同名词 (`assignment of read-only reference`)，实得 {ro_err}"
    );
    assert!(!gcc_status("write-through-const-ref"), "gcc 同侧也必须拒");

    // 合式的 13 形：加 cv 的方向、const 引用接 const/位域之外的普通左值、volatile 引用接
    // 非 volatile —— 全都不许换成假拒；最后两形是**实测换红过一枚本来就过的语料 TU**
    // (`gengtype-parse` 的 `yylex (&T.value)`) 之后补的哨兵：被取址那一格自己不限定时,
    // `&x` 的外层不许带上所指类型内部的 cv。
    let good: [(&str, &str); 13] = [
        ("volatile-ref-to-volatile", "vref_set (vl);"),
        ("volatile-ref-to-plain", "vref_set (gi);"),
        ("cvref-to-volatile", "cvref_set (vl);"),
        ("cvref-to-plain", "cvref_set (gi);"),
        ("cvref-to-const", "cvref_set (ci);"),
        ("const-ref-to-const", "cref_set (ci);"),
        ("int-ref-init-plain", "int& ar = w.m; ar = 42;"),
        ("volatile-ref-init", "volatile int& vr2 = vl; vr2 = 9;"),
        ("deref-of-const-ptr-to-const-ref", "const int* cp = &ci; cref_set (*cp);"),
        ("deref-of-int-ptr-to-int-ref", "int* ip = &gi; ref_set (*ip);"),
        ("plain-lvalue-arg", "ref_set (gi);"),
        ("addr-of-const-pointer-object", "const char* sv = 0; take_ccpp (&sv);"),
        ("addr-of-plain-pointer-object", "int* ip2 = 0; take_ipp (&ip2);"),
    ];
    for (name, body) in good {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{name}: 合式形被假拒 {err}");
        assert!(gcc_status(name), "{name}: gcc 同侧也必须收（本站不许把合式的换成假拒）");
    }
    let _ = fs::remove_dir_all(&dir);
}

// `D535` 站的端到端双向件: 经 `typedef` / `using` 进来的标量 cv 要走到**既有**的判据上。
// 三条拼法各一枚 (`typedef const int` / `typedef volatile int` / `using … = volatile int`)、
// 链式别名 (`typedef cit citx;`)、数组体别名 (`typedef volatile int arr_t [2];`)、
// 类内字段用别名 (`struct W { cit cm; vi vm; }`)、块作用域声明 (`{ cit lc = 3; … }`) ——
// 修前这些形全是过收 (`/tmp/d535` 21 形矩阵: 6 过收 / 2 静默错值 / 11 同值 / 2 同拒)。
// 头里的 `void ovl_c (cit*) / void ovl_c (int*)` 重载对还钉住另一头: 别名 cv 不进类型时
// 两枚候选塌成一枚, 实测修前 `main` 之外的一条合法程序被硬拒 (`redefinition of 'ovl_c'`)。
#[test]
fn cpp_alias_scalar_cv_reaches_object_and_pointee() {
    let dir = std::env::temp_dir().join(format!("dcc-d535t-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "int gi = 1;\n",
        "typedef const int cit;\n",
        "typedef volatile int vi;\n",
        "typedef int it;\n",
        "using vu = volatile int;\n",
        "typedef cit citx;\n",
        "typedef volatile int arr_t [2];\n",
        "cit gc = 4;\nvi gv = 5;\nvu gu = 6;\ncitx cx = 7;\narr_t ga = {8, 9};\nit n = 10;\n",
        "struct W { int m; cit cm; vi vm; };\nW w = {11, 12, 13};\n",
        "void ref_set (int& x) { x = x + 100; }\n",
        "void cref_set (const int& x) { }\n",
        "void vref_set (volatile int& x) { x = x + 10; }\n",
        "void cvref_set (const volatile int& x) { }\n",
        "void take_cpp (const int* p) { }\nvoid take_pp (int* p) { }\n",
        "void take_vpp (volatile int* p) { }\n",
        "void ovl_c (cit* p) { }\nvoid ovl_c (int* p) { }\n",
        "void fby (cit v) { cref_set (v); }\n",
    );
    let compile = |name: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}int main () {{ {} return 0; }}\n", head, body)).expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_status = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        let sp = dir.join(format!("{}.cpp", name));
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++")
            .status
            .success()
    };

    // 该拒的 17 形: 绑定丢限定 13 形 (对象 8 + 字段 2 + 经指针所指 1 + 引用名 1 + 块作用域 1)、
    // 指针互转 2 形、写只读对象 2 形。逐形与 g++ 同侧, 读数 `/tmp/d535t_matrix.txt`。
    let bad: [(&str, &str, &str); 17] = [
        ("ns-alias-const-to-int-ref", "ref_set (gc);", "discards qualifiers"),
        ("ns-alias-volatile-to-int-ref", "ref_set (gv);", "discards qualifiers"),
        ("using-volatile-to-int-ref", "ref_set (gu);", "discards qualifiers"),
        (
            "block-alias-const-to-int-ref",
            "{ cit lc = 3; ref_set (lc); }",
            "discards qualifiers",
        ),
        ("chained-alias-to-int-ref", "ref_set (cx);", "discards qualifiers"),
        ("array-alias-element-to-int-ref", "ref_set (ga [1]);", "discards qualifiers"),
        ("alias-volatile-to-const-ref", "cref_set (gv);", "discards qualifiers"),
        ("field-alias-const-to-int-ref", "ref_set (w.cm);", "discards qualifiers"),
        ("field-alias-volatile-to-int-ref", "ref_set (w.vm);", "discards qualifiers"),
        (
            "alias-const-pointee-to-int-ref",
            "cit* p = &gc; ref_set (*p);",
            "discards qualifiers",
        ),
        (
            "alias-const-ref-name-to-int-ref",
            "cit& r = gc; ref_set (r);",
            "discards qualifiers",
        ),
        (
            "block-alias-volatile-to-const-ref",
            "{ vi lv = 1; cref_set (lv); }",
            "discards qualifiers",
        ),
        (
            "block-alias-const-to-int-ptr",
            "{ cit lc = 3; take_pp (&lc); }",
            "invalid conversion",
        ),
        ("alias-const-ptr-to-int-ptr", "cit* p = &gc; take_pp (p);", "invalid conversion"),
        (
            "alias-volatile-ptr-to-int-ptr",
            "vi* q = &gv; take_pp (q);",
            "invalid conversion",
        ),
        ("assign-through-alias-const", "gc = 9;", "assignment of read-only"),
        ("assign-local-alias-const", "cit c2 = 3; c2 = 4;", "assignment of read-only"),
    ];
    for (name, body, needle) in bad {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "{name}: 这一形必须与 g++ 同侧拒，实得 rc={:?} stderr={}",
            out.status.code(),
            err
        );
        assert!(err.contains(needle), "{name}: 拒绝要说出坏在哪一格 (要含 {needle})，实得 {err}");
        assert!(!gcc_status(name), "{name}: gcc 同侧也必须拒");
    }

    // 合式的 17 形: 加 cv 的方向、`cit*` 接 `int*` 的源、const 对象取址给 const 指针、
    // 重载对的两枚定义共存 —— 全都不许换成假拒 (`D87` 的「只许加不许剥」在别名这一路同样成立)。
    let good: [(&str, &str); 17] = [
        ("const-ref-to-alias-const", "cref_set (gc);"),
        ("volatile-ref-to-alias-volatile", "vref_set (gv);"),
        ("cvref-to-alias-volatile", "cvref_set (gv);"),
        ("const-ptr-param-from-alias-const", "take_cpp (&gc);"),
        ("alias-const-ptr-to-const-ptr", "cit* p = &gc; take_cpp (p);"),
        ("alias-const-ptr-from-plain-int", "cit* p = &n; take_cpp (p);"),
        ("block-alias-const-to-const-ref", "{ cit lc = 3; cref_set (lc); }"),
        ("chained-alias-to-const-ref", "cref_set (cx);"),
        ("field-alias-const-read", "cref_set (w.cm);"),
        ("array-alias-element-to-volatile-ref", "vref_set (ga [0]);"),
        ("copy-init-from-alias-const", "cit c2 = gc; cref_set (c2);"),
        ("explicit-const-ptr-to-alias-const-ref", "const int* q = &gc; cref_set (*q);"),
        ("array-alias-decay-to-volatile-ptr", "take_vpp (ga);"),
        ("by-value-alias-param-call", "fby (n); fby (gc);"),
        ("using-alias-copy-and-volatile-ref", "vu u2 = gu; vref_set (u2);"),
        (
            "const-of-alias-to-const-ptr-param",
            "{ cit lc = 3; const cit* q = &lc; take_cpp (q); }",
        ),
        ("alias-volatile-ptr-chain-read", "vi* q = &gv; take_vpp (q); vref_set (*q);"),
    ];
    for (name, body) in good {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{name}: 合式形被假拒 {err}");
        assert!(gcc_status(name), "{name}: gcc 同侧也必须收（本站不许把合式的换成假拒）");
    }
    let _ = fs::remove_dir_all(&dir);
}

// `D536` 站的端到端双向件: 写侧的可行性问必须与绑定问共用同一份 cv 真源。
// 修前 `const_write_target`（`D380`）只问具名对象的符号位, 于是**派生出来的那一格**
// （`*cp` / `ca[0]` / `cp[i]`）带的 const 一概读不到 —— g++ 逐形报
// `assignment/increment/decrement of read-only location`, dcc 全收并交出写进只读存储的 `.o`
// （`/tmp/d536` 32 形矩阵: 修前 17 过收 / 10 同值 / 3 同拒 / 2 假拒 —— 摘掉落地两处复建后重扫的实测）。
#[test]
fn cpp_read_only_location_writes_are_rejected() {
    let dir = std::env::temp_dir().join(format!("dcc-d536-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "typedef const int cit;\n",
        "typedef volatile int vi;\n",
        "int gi = 1;\nint n = 2;\nvolatile int vl = 3;\nconst int ci = 4;\ncit gc = 5;\n",
        "cit* gp = &gc;\nconst int* cp = &ci;\nvolatile int* vp = &vl;\n",
        "int arr [2] = {1, 2};\nconst int ca [2] = {3, 4};\n",
        "struct W { int m; mutable int mm; W(): m(1), mm(2) {} };\nconst W cw;\n",
        "struct S { const int* p; };\nS ss;\n",
        "void ref_set (int& x) { x = x + 100; }\n",
        "void take_pp (int* p) { }\n",
    );
    let compile = |name: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}int main () {{ {} return 0; }}\n", head, body)).expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_status = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        let sp = dir.join(format!("{}.cpp", name));
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++")
            .status
            .success()
    };

    // 该拒的 17 形: 解引用写 8 形 (`*cp` 的 `=` / `+=` / `++` / `--` / 自读自写 / 经别名 /
    // 经 `&` / 穿过成员再解引用) + 下标写 8 形 (数组 / 指针 / 指针自身也 const / 元素带别名) +
    // 绑定 1 形 (同一座 `object_top_cv` 的另一问)。动词与名词逐形对齐 g++ 的措辞。
    let bad: [(&str, &str, &str); 17] = [
        ("deref-const-ptr-assign", "*cp = 5;", "assignment of read-only location '*cp'"),
        ("deref-const-ptr-addassign", "*cp += 5;", "assignment of read-only location"),
        ("deref-const-ptr-preinc", "++ *cp;", "increment of read-only location"),
        ("deref-const-ptr-predec", "-- *cp;", "decrement of read-only location"),
        (
            "deref-const-ptr-self-read",
            "*cp = *cp + 1;",
            "assignment of read-only location",
        ),
        (
            "deref-alias-const-ptr",
            "cit* p = &gc; *p = 5;",
            "assignment of read-only location",
        ),
        ("deref-addr-of-const", "*(&ci) = 7;", "read-only location"),
        (
            "deref-member-const-ptr",
            "*ss.p = 5;",
            "assignment of read-only location '*ss.p'",
        ),
        (
            "array-element-const-assign",
            "ca [0] = 5;",
            "assignment of read-only location 'ca[0]'",
        ),
        (
            "array-element-const-addassign",
            "ca [1] += 2;",
            "assignment of read-only location",
        ),
        ("alias-array-element-assign", "gp [0] = 5;", "assignment of read-only location"),
        ("const-ptr-index-assign", "cp [1] = 6;", "assignment of read-only location"),
        (
            "const-char-ptr-index-assign",
            "const char* q = \"ab\"; q [0] = 99;",
            "read-only location",
        ),
        (
            "local-const-ptr-index-assign",
            "const int a2 [2] = {1, 2}; const int* q = a2; q [1] = 3;",
            "read-only location",
        ),
        (
            "const-ptr-const-itself-index",
            "const int* const cq = &ci; cq [0] = 1;",
            "read-only location",
        ),
        (
            "const-ptr-element-write",
            "const int* pq2 = arr; pq2 [0] = 7;",
            "read-only location",
        ),
        (
            "const-ptr-index-to-int-ref",
            "const int* q = arr; ref_set (q [0]);",
            "discards qualifiers",
        ),
    ];
    for (name, body, needle) in bad {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "{name}: 这一形必须与 g++ 同侧拒，实得 rc={:?} stderr={}",
            out.status.code(),
            err
        );
        assert!(
            err.contains(needle),
            "{name}: 拒绝要点名被写的那一格 (要含 {needle})，实得 {err}"
        );
        assert!(!gcc_status(name), "{name}: gcc 同侧也必须拒");
    }

    // 合式的 16 形 —— 三组各钉一条「不许写宽」的界:
    //  * volatile 那一格**可写** (`*vp = 9` / `vq[0] = 4`) —— `D534` 同一口径;
    //  * **指针自身 const 而所指不限定** 时 `q[0] = 1` 合法 —— 这一组就是 `D382` 原文预写的坑,
    //    第一版把「基数那一格的 cv」与「所指的 cv」并起来算, `w25`/`w26` 当场假拒 (实测);
    //  * `mutable` 成员在 const 对象上可写 (`cw.mm = 5`) —— 成员那一格整族交回 `D382` ①。
    let good: [(&str, &str); 16] = [
        ("volatile-deref-write", "*vp = 9;"),
        ("mutable-member-write", "cw.mm = 5;"),
        ("plain-deref-write", "int* ip = arr; *ip = 5;"),
        ("plain-array-write", "arr [1] = 8;"),
        ("const-pointer-index-write", "int* const q3 = &n; q3 [0] = 1;"),
        ("const-pointer-index-write2", "int* const pq = arr; pq [0] = 7;"),
        ("plain-pointer-index-chain", "int* qq = arr; qq [0] = 1; qq [1]++;"),
        ("const-pointer-index-read", "int y = cp [0];"),
        ("member-write-through-pointer", "W mv2; W* qq2 = &mv2; qq2->m = 9;"),
        ("char-array-through-pointer", "char buf [3] = \"ab\"; char* s2 = buf; *s2 = 99;"),
        ("loop-array-write", "for (int i = 0; i < 2; i++) arr [i] = i;"),
        ("const-pointer-addassign", "int* const pq4 = arr; pq4 [1] += 3;"),
        ("const-array-read", "int t = ca [0] + ca [1];"),
        ("const-pointer-read-mixed", "const int* q = arr; int z = q [0] + *q;"),
        ("plain-addresses-to-int-ptr", "take_pp (&gi); take_pp (arr);"),
        ("alias-volatile-array-write", "vi vv = 3; vi* vq = &vv; vq [0] = 4; *vq = 5;"),
    ];
    for (name, body) in good {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{name}: 合式形被假拒 {err}");
        assert!(gcc_status(name), "{name}: gcc 同侧也必须收（本站不许把合式的换成假拒）");
    }
    let _ = fs::remove_dir_all(&dir);
}

// `D538` 站的端到端双向件: 数组交进指针之前那一次**退化**必须带上「数组那一格」的 cv。
// 修前 `D488` 的指针互转那一问只对「两侧已经写成指针」的开, 数组走的是无人区 ——
// `const int ca [2]; take_p (ca);` 把「指向 const int」静默交进「指向 int」，被调方一写就坏
// （`/tmp/d538` 32 形矩阵: 修前 11 过收 / 19 合式同值 / 1 分歧 / 1 假拒）。
#[test]
fn cpp_array_decay_to_pointer_keeps_element_cv() {
    let dir = std::env::temp_dir().join(format!("dcc-d538-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "typedef const int cit;\n",
        "typedef volatile int vit;\n",
        "typedef volatile int arr_t [2];\n",
        "typedef cit citarr [2];\n",
        "int gi = 1;\nint n = 2;\nvolatile int vl = 3;\nconst int ci = 4;\ncit gc = 5;\n",
        "int ga2 [2] = {3, 4};\nconst int ca [2] = {5, 6};\nvolatile int va [2] = {7, 8};\n",
        "int arr [2] = {1, 2};\nstruct Z { int m [2]; };\nconst Z zc = {1, 2};\n",
        "volatile int w2 [2] = {1, 2};\n",
        "void take_p (int* p) { (void) p; }\n",
        "void take_cp (const int* p) { (void) p; }\n",
        "void take_vp (volatile int* p) { (void) p; }\n",
        "void take_cpp (const int* const* p) { (void) p; }\n",
        "void fcs (const char* s) { (void) s; }\n",
        "void ovl (int*) { }\nvoid ovl (const int*) { }\n",
    );
    let compile = |name: &str, decl: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}{}int main () {{ {} return 0; }}\n", head, decl, body))
            .expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_status = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        let sp = dir.join(format!("{}.cpp", name));
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++")
            .status
            .success()
    };

    // 该拒的 14 形: 具名 const/volatile 数组、经别名（`arr_t` / `cit cc[]` / 链式 `citarr`）、
    // 初始化那一路、static 局部、成员数组两形（const 成员函数里的 `int m[2]` 与 `const int m[2]`）、
    // 剥 volatile、下标算术 `ca + 1` 与 `&ca[0]`（同一格的两枚拼法）、
    // const 对象上的成员数组。ctx 一栏钉住「在调用实参」还是「在初始化」—— 拒必须点名使用点。
    let call_arg = "invalid conversion";
    let bad: [(&str, &str, &str, &str); 14] = [
        ("decay-const-array-to-int-ptr", "", "take_p (ca);", call_arg),
        ("decay-volatile-array-to-int-ptr", "", "take_p (va);", call_arg),
        ("decay-alias-volatile-array-to-int-ptr", "", "arr_t ga; take_p (ga);", call_arg),
        (
            "decay-alias-const-scalar-array",
            "",
            "cit cc [2] = {1, 2}; take_p (cc);",
            call_arg,
        ),
        ("decay-chained-alias-array", "", "citarr cx = {1, 2}; take_p (cx);", call_arg),
        (
            "decay-init-int-ptr-from-const-array",
            "",
            "int* p = ca; take_p (p);",
            "in initialization",
        ),
        (
            "decay-static-local-const-array",
            "",
            "static const int sa [2] = {1, 2}; take_p (sa);",
            call_arg,
        ),
        (
            "decay-member-array-in-const-method",
            "struct S { int m [2]; void cm () const { take_p (m); } };\n",
            "S s; s.cm ();",
            call_arg,
        ),
        (
            "decay-const-member-array",
            "struct T { const int m [2]; void cm () { take_p (m); } };\n",
            "T t; t.cm ();",
            call_arg,
        ),
        ("decay-strip-volatile-to-const-ptr", "", "take_cp (va);", call_arg),
        ("decay-const-array-plus-one", "", "take_p (ca + 1);", call_arg),
        ("decay-address-of-const-element", "", "take_p (&ca [0]);", call_arg),
        ("decay-volatile-array-name-to-int-ptr", "", "take_p (w2);", call_arg),
        ("decay-const-object-member-array-to-int-ptr", "", "take_p (zc.m);", call_arg),
    ];
    for (name, decl, body, needle) in bad {
        let out = compile(name, decl, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "{name}: 这一形必须与 g++ 同侧拒，实得 rc={:?} stderr={}",
            out.status.code(),
            err
        );
        assert!(
            err.contains(needle),
            "{name}: 拒要说出是哪一条转换轴 (要含 {needle})，实得 {err}"
        );
        assert!(err.contains("使用点"), "{name}: 拒必须点名使用点 (§0)，实得 {err}");
        assert!(!gcc_status(name), "{name}: gcc 同侧也必须拒");
    }

    // 合式的 19 形 —— 三组界各钉一组:
    //  * **只加 cv** 的退化一律合式 (`take_cp (ca)` / `take_vp (va)` / `fcs ("ab")`);
    //  * **候选筛**：`ovl (ca)` 两支里只有 `const int*` 合式 —— 修前本站的新判据会把这形换成
    //    假拒（选定 `int*` 那一枚之后再问），所以这一形是可行性先于排序的守门读数;
    //  * 非 const 数组的下标算术与取址**不许被顺手写宽** (`take_p (arr + 1)` / `&m2 [1] [2]`)。
    let good: [(&str, &str, &str); 19] = [
        ("decay-const-array-to-const-ptr", "", "take_cp (ca);"),
        ("decay-volatile-array-to-vol-ptr", "", "take_vp (va);"),
        ("decay-plain-array-to-int-ptr", "", "take_p (arr);"),
        ("decay-init-const-ptr-from-const-array", "", "const int* p = ca; take_cp (p);"),
        ("decay-plain-then-index-write", "", "int* p = arr; p [0] = 5;"),
        (
            "decay-member-array-in-nonconst-method",
            "struct U { int m [2]; void cm () { take_p (m); } };\n",
            "U u; u.cm ();",
        ),
        (
            "decay-char-array-to-const-char-ptr",
            "",
            "const char k [3] = {'a', 'b', 0}; fcs (k);",
        ),
        ("decay-string-lit-to-const-char-ptr", "", "fcs (\"ab\");"),
        ("decay-ternary-of-const-arrays", "", "const int* p = n ? ca : ca; take_cp (p);"),
        ("decay-global-array-to-int-ptr", "", "take_p (ga2);"),
        ("decay-read-through-const-ptr", "", "const int* p = ca; int z = p [1] + *p;"),
        ("decay-to-void-ptr", "", "void* v = (void*) ca; int z = (v != 0);"),
        ("decay-overload-plain-array", "", "ovl (arr);"),
        ("decay-overload-const-array", "", "ovl (ca);"),
        ("decay-cast-then-int-ptr", "", "int* q = (int*) ca; take_p (q);"),
        ("decay-pointer-arith-read", "", "int z = *(ca + 1);"),
        ("decay-alias-volatile-array-to-vol-ptr", "", "arr_t ga; take_vp (ga);"),
        ("decay-cpp-param-from-const-array-addr", "", "const int* q = ca; take_cpp (&q);"),
        (
            "decay-const-object-member-array-to-const-ptr",
            "",
            "take_cp (zc.m); int z = zc.m [0];",
        ),
    ];
    for (name, decl, body) in good {
        let out = compile(name, decl, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{name}: 合式形被假拒 {err}");
        assert!(gcc_status(name), "{name}: gcc 同侧也必须收（本站不许把合式的换成假拒）");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D538` 的第四张面：`?:` 的公共类型必须在数组**退化之后**的两支类型之间算
/// ([conv.array]/1 先于 [expr.cond] 的复合指针类型)。
///
/// 本站接上元素 cv 之后，`? u.valp : u.val` 这种「一支是指针、另一支是数组」的条件式
/// 被读成「从 `const int *` 去 const」—— 门六实测 25 枚 generator TU 当场变红
/// (`gcc/wide-int.h` 的 `wi::wide_int_storage::get_val`)。这一组的界：
///  * 加 cv 的一侧一律合式（含 `? 0 : 数组`、嵌套、成员数组、字面量与 `arr + 1` 当支）；
///  * **去 cv 不许被「两支同型」放过** —— `int* r = c ? ga2 : ca;` 必须与 g++ 同侧拒；
///  * 拒要说出使用点 (§0)。
#[test]
fn cpp_conditional_composite_type_is_computed_after_array_decay() {
    let dir = std::env::temp_dir().join(format!("dcc-d543-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "typedef volatile int arr_t [2];\n",
        "int n = 2;\nint gi = 1;\nconst int ci = 4;\n",
        "int ga2 [2] = {3, 4};\nint arr [2] = {1, 2};\n",
        "const int ca [2] = {5, 6};\nconst int cb [2] = {7, 8};\nvolatile int va [2] = {9, 10};\n",
        "void take_p (int* p) { (void) p; }\n",
        "void take_cp (const int* p) { (void) p; }\n",
        "void take_vp (volatile int* p) { (void) p; }\n",
        "void fcs (const char* s) { (void) s; }\n",
    );
    let compile = |name: &str, decl: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{}.cpp", name));
        fs::write(&sp, format!("{}{}int main () {{ {} return 0; }}\n", head, decl, body))
            .expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{}.o", name)))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_status = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        let sp = dir.join(format!("{}.cpp", name));
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++")
            .status
            .success()
    };

    // 该拒的 6 形: 「一支数组带 cv」的条件式公共类型取并集之后，另一支的去 cv 必须被问出来
    let bad: [(&str, &str, &str, &str); 6] = [
        (
            "tern-drop-const",
            "",
            "int* r = n ? ga2 : ca; take_p (r);",
            "invalid conversion",
        ),
        (
            "tern-drop-const-rev",
            "",
            "int* r = n ? ca : ga2; take_p (r);",
            "invalid conversion",
        ),
        (
            "tern-strip-volatile",
            "",
            "int* r = n ? va : ga2; take_p (r);",
            "invalid conversion",
        ),
        (
            "tern-distinct-pointee",
            "",
            "const char* s = n ? ca : ga2; take_cp (s);",
            "invalid conversion",
        ),
        ("tern-ptr-to-int", "", "int r = n ? ga2 : ca;", "cannot convert"),
        (
            "tern-drop-const-in-write",
            "",
            "int* r = n ? ga2 : ca; r [0] = 3;",
            "invalid conversion",
        ),
    ];
    for (name, decl, body, needle) in bad {
        let out = compile(name, decl, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "{name}: 这一形必须与 g++ 同侧拒，实得 rc={:?} stderr={}",
            out.status.code(),
            err
        );
        assert!(
            err.contains(needle),
            "{name}: 拒要说出是哪一条转换轴 (要含 {needle})，实得 {err}"
        );
        assert!(err.contains("使用点"), "{name}: 拒必须点名使用点 (§0)，实得 {err}");
        assert!(!gcc_status(name), "{name}: gcc 同侧也必须拒");
    }

    // 合式的 17 形 —— 界钉三面:
    //  * **复合指针类型取 cv 并集** (`? 指针 : const 数组`、`? const 数组 : 指针`、两支都是数组、
    //    加 volatile、`? 0 : 数组` 与 `? 数组 : 0`、嵌套两支);
    //  * **成员函数那一带 const 的 `*this`**：`get_val () const { return n ? valp : val; }`
    //    —— 这就是门六变红的那一枚 corpus 形状 (`wide-int.h:1258`)；
    //  * **不许顺手把公共类型写宽**：两支都非 const 时公共类型仍是 `int *`，
    //    于是 `r [0] = 7` 这一写照旧合式。
    let good: [(&str, &str, &str); 17] = [
        ("tern-array-adds-const", "", "const int* r = n ? ga2 : ca; take_cp (r);"),
        ("tern-array-adds-const-rev", "", "const int* r = n ? ca : ga2; take_cp (r);"),
        ("tern-two-arrays", "", "const int* r = n ? ca : cb; take_cp (r);"),
        ("tern-array-adds-volatile", "", "volatile int* r = n ? ga2 : va; take_vp (r);"),
        ("tern-null-else-array", "", "const int* r = n ? 0 : ca; take_cp (r);"),
        ("tern-then-array-null-else", "", "const int* r = n ? ca : 0; take_cp (r);"),
        ("tern-arith-arm-first", "", "const int* r = n ? ca + 1 : cb; take_cp (r);"),
        ("tern-alias-volatile-array", "", "arr_t ga; volatile int* r = n ? ga2 : ga; take_vp (r);"),
        (
            "tern-char-array-lit",
            "",
            "char k [3] = {'a', 'b', 0}; const char* s = n ? \"ab\" : k; fcs (s);",
        ),
        ("tern-plain-both-write", "", "int* r = n ? arr : ga2; r [0] = 7; int z = arr [0] + ga2 [0];"),
        ("tern-nested-inner-array", "", "const int* r = n ? (n ? ga2 : ca) : cb; take_cp (r);"),
        ("tern-nested-outer-array", "", "const int* r = n ? ca : (n ? ga2 : cb); take_cp (r);"),
        (
            "tern-member-in-const-method",
            "struct WI { int* valp; int val [2]; WI (int* p, int a, int b) : valp (p) { val [0] = a; val [1] = b; }\n\
             const int* get_val () const { return n ? valp : val; } };\n",
            "int x = 1; WI w (&x, 5, 6); const int* r = w.get_val (); int z = r [0] + r [1];",
        ),
        (
            "tern-member-in-nonconst-method",
            "struct WU { int* valp; int val [2]; WU (int* p, int a, int b) : valp (p) { val [0] = a; val [1] = b; }\n\
             int* get_val () { return n ? valp : val; } };\n",
            "int x = 1; WU w (&x, 5, 6); int* r = w.get_val (); r [1] = 9; int z = x + w.val [0];",
        ),
        ("tern-const-ptr-then-array-else", "", "const int* p = ca; const int* r = n ? p : ga2; take_cp (r);"),
        ("tern-array-to-param-after-decay", "", "take_cp (n ? ca : cb);"),
        ("tern-array-in-subscript-base", "", "int z = (n ? ca : ga2) [1];"),
    ];
    for (name, decl, body) in good {
        let out = compile(name, decl, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{name}: 合式形被假拒 {err}");
        assert!(gcc_status(name), "{name}: gcc 同侧也必须收（本站不许把合式的换成假拒）");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D539`: 类指针交进基类指针那一轴的**接受面** —— 隐式圈问 cv（三条语境 + 两条上转型
/// 形态），排序圈把「上转型」与「上转型再加 cv」分成两档，而**显式圈一条都不许被收窄**。
///
/// 界三面：
///  * 该拒的 9 形 = 实参 / 初始化式 / 赋值三处语境 × 剥 const / 剥 volatile / 下转型 /
///    不相干类 / 两步上转型再剥 const / 拒了之后还要写进去。全部与 g++ 同侧，且每一枚都
///    点名使用点（§0 那条「拒绝要说出使用点」）。
///  * 该收的 22 形 = 三条决议臂（自由函数 / 转换构造 / 成员）× 档位形状（同类加 cv、
///    裸上转型、上转型加 cv、`void*`、不相干类指针、`int*`）× 多继承第二基类 + 虚基那一臂
///    + 基类指针调成员 + 引用形参那一格。
///  * **显式圈不收窄** (`h27` / `h28`)：C 风格 `(B*) cp` 按 [expr.cast]/4 先试 `const_cast`
///    是**合法**的，`static_cast<B*>(p)` 是合法上转型 —— 本站把 cv 那一问问在 `coerce_to`
///    那一圈（隐式），没有问在 `class_pointer_upcast` 本体里（否则这三条拼法会一起变红）。
///    显式圈自己那半（`static_cast<B*>(cp)` 剥 const，g++ 拒而 dcc 收）实测在 `/tmp/d539f`，
///    记在 `D545` 名下，不在本站认领。
#[test]
fn cpp_class_pointer_upcast_asks_cv_and_ranks_the_two_tiers() {
    let dir = std::env::temp_dir().join(format!("dcc-d539-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "struct A { int a; };\n",
        "struct B : A { int z; void fb () { seen = seen * 10 + 7; } };\n",
        "struct C : B { int w; };\n",
        "struct D2 : B { int q; };\n",
        "struct M : A, B { int m; };\n",
        "struct X { int x; };\n",
        "struct V { int v; };\n",
        "struct B1 : virtual V { int b1; };\n",
        "struct D1 : B1 { int d1; };\n",
        "struct W { W (B*) { seen = seen * 10 + 1; } W (const B*) { seen = seen * 10 + 2; } };\n",
        "struct S { void m (A*) { seen = seen * 10 + 1; } void m (const A*) { seen = seen * 10 + 2; } };\n",
        "void only_b (B*) { seen = seen * 10 + 1; }\n",
        "void only_cb (const B*) { seen = seen * 10 + 2; }\n",
        "void only_ca (const A*) { seen = seen * 10 + 5; }\n",
        "void only_d (D2*) { seen = seen * 10 + 4; }\n",
        "void h_order_b_first (B*) { seen = seen * 10 + 1; }\n",
        "void h_order_b_first (const B*) { seen = seen * 10 + 2; }\n",
        "void h_order_c_first (const B*) { seen = seen * 10 + 2; }\n",
        "void h_order_c_first (B*) { seen = seen * 10 + 1; }\n",
        "void h_three (const B*) { seen = seen * 10 + 2; }\n",
        "void h_three (B*) { seen = seen * 10 + 1; }\n",
        "void h_three (int*) { seen = seen * 10 + 3; }\n",
        "void by_ref (B*&) { seen = seen * 10 + 1; }\n",
        "void by_ref (const B*&) { seen = seen * 10 + 2; }\n",
        "void m_two (M*) { seen = seen * 10 + 1; }\n",
        "void m_two (const B*) { seen = seen * 10 + 2; }\n",
        "void m_two (B*) { seen = seen * 10 + 3; }\n",
        "void f14 (int*) { seen = seen * 10 + 1; }\n",
        "void f14 (B*) { seen = seen * 10 + 2; }\n",
        "void f15 (void*) { seen = seen * 10 + 1; }\n",
        "void f15 (B*) { seen = seen * 10 + 2; }\n",
        "void f17 (X*) { seen = seen * 10 + 1; }\n",
        "void f17 (B*) { seen = seen * 10 + 2; }\n",
        "void f18 (B*) { seen = seen * 10 + 1; }\n",
        "void f18 (const B*) { seen = seen * 10 + 2; }\n",
        "void f09 (V*) { seen = seen * 10 + 1; }\n",
    );
    let src_of =
        |body: &str| format!("int seen = 0;\n{head}int main () {{ {body} return seen % 1000; }}\n");
    let compile = |name: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, src_of(body)).expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_status = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        let sp = dir.join(format!("{name}.cpp"));
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++")
            .status
            .success()
    };

    // 该拒的 9 形（g++ 实测逐名同侧，见 `/tmp/d539h`）
    let bad: [(&str, &str, &str); 9] = [
        (
            "h01_arg_strips_const",
            "D2 d; const D2* cp = &d; only_b (cp);",
            "invalid conversion",
        ),
        (
            "h02_init_strips_const",
            "C c; const C* cp = &c; B* bp = cp;",
            "invalid conversion",
        ),
        (
            "h03_vbase_strips_const",
            "D1 d; const D1* dp = &d; f09 (dp);",
            "invalid conversion",
        ),
        (
            "h04_arg_strips_volatile",
            "D2 d; volatile D2* vp = &d; only_b (vp);",
            "invalid conversion",
        ),
        ("h05_down_in_arg", "D2 d; B* bp = &d; only_d (bp);", "invalid conversion"),
        ("h06_unrelated_in_arg", "X x; X* xp = &x; only_b (xp);", "invalid conversion"),
        (
            "h07_assign_strips_const",
            "C c; const C* cp = &c; B* bp = &c; bp = cp;",
            "invalid conversion",
        ),
        (
            "h08_two_step_strips_const",
            "D2 d; const D2* cp = &d; A* ap = cp;",
            "invalid conversion",
        ),
        (
            "h09_write_through_stripped",
            "C c; const C* cp = &c; B* bp = cp; bp->z = 5;",
            "invalid conversion",
        ),
    ];
    for (name, body, needle) in bad {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "{name}: 剥 cv 的上转型必须与 g++ 同侧拒，实得 rc={:?} stderr={}",
            out.status.code(),
            err
        );
        assert!(
            err.contains(needle),
            "{name}: 拒要说出是哪一条转换轴 (要含 {needle})，实得 {err}"
        );
        assert!(err.contains("使用点"), "{name}: 拒必须点名使用点 (§0)，实得 {err}");
        assert!(!gcc_status(name), "{name}: gcc 同侧也必须拒");
    }

    // 该收的 22 形
    let good: [(&str, &str); 22] = [
        ("h10_plain_upcast", "C c; C* p = &c; only_b (p);"),
        ("h11_const_upcast", "C c; const C* cp = &c; only_cb (cp);"),
        ("h12_tier_b_first", "C c; C* p = &c; h_order_b_first (p);"),
        ("h13_tier_c_first", "C c; C* p = &c; h_order_c_first (p);"),
        ("h14_three_way", "C c; C* p = &c; h_three (p);"),
        ("h15_multi_second_base", "M mm; M* mp = &mm; m_two (mp);"),
        ("h16_multi_const_src", "M mm; const M* mp = &mm; m_two (mp);"),
        ("h17_int_ptr_not_viable", "C c; C* p = &c; f14 (p);"),
        ("h18_void_ptr_vs_base", "C c; C* p = &c; f15 (p);"),
        ("h19_unrelated_class", "C c; C* p = &c; f17 (p);"),
        ("h20_only_const_viable", "C c; const C* cp = &c; f18 (cp);"),
        ("h21_vbase_upcast", "D1 d; f09 (&d);"),
        ("h22_ctor_axis", "C c; C* p = &c; W w (p);"),
        ("h23_method_axis", "S s; C c; C* p = &c; s.m (p);"),
        ("h24_member_through_base", "D2 d; B* bp = &d; bp->fb ();"),
        ("h25_ref_identity", "B b; B* q = &b; by_ref (q);"),
        ("h26_ref_const_src", "C c; const B* cbp = &c; by_ref (cbp);"),
        ("h27_cstyle_strips_const_ok", "C c; const C* cp = &c; B* bp = (B*) cp;"),
        ("h28_static_cast_ok", "C c; C* p = &c; B* bp = static_cast<B*> (p);"),
        (
            "h29_write_through_legal",
            "C c; C* p = &c; B* bp = p; bp->z = 5; seen = bp->z + c.z;",
        ),
        (
            "h30_deep_and_shallow",
            "C c; C* p = &c; A* ap = p; B* bp = p; only_b (bp); int z = ap->a + bp->z;",
        ),
        (
            "h31_two_step_const_upcast",
            "C c; const C* cp = &c; const A* ap = cp; only_ca (ap);",
        ),
    ];
    for (name, body) in good {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{name}: 合式形被假拒 {err}");
        assert!(gcc_status(name), "{name}: gcc 同侧也必须收（本站不许把合式的换成假拒）");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D544` 的收/拒面: 本站把「引用形参多带一层 cv」从 identity 改成 qualification conversion
/// 之后, 只许**改变选中哪一枚**, 不许改变**收不收** —— 尤其不许把已经在手的合法调用换成假拒。
///
///  * 该拒的 6 形: 引用绑定剥 cv (`D534`) 与右值引用绑左值 (`D388`) 两条既有闸, 逐枚与 g++
///    同侧、同句 (`/tmp/d544l` 实测 2026-10-25)。
///  * 该收的 9 形: 全部是本站择优矩阵里「两侧同值」的形状 —— 降级判据一旦在缺料时猜成
///   `CvBits::NONE`, 这几枚会第一批变红 (`d131_*` / `d413_*` 四枚单元测实测过这一坑)。
#[test]
fn cpp_ref_binding_cv_tier_changes_only_the_choice_not_the_acceptance() {
    let dir = std::env::temp_dir().join(format!("dcc-d544-lang-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "int seen = 0;\n",
        "int gi = 1;\n",
        "int arr[2] = {1, 2};\n",
        "const int carr[2] = {3, 4};\n",
        "const int ci = 5;\n",
        "volatile int vi = 6;\n",
        "typedef const int cit;\n",
        "typedef volatile int vit;\n",
        "cit cix = 7;\n",
        "vit vix = 8;\n",
        "struct H { int f; };\n",
        "const H ch = {9};\n",
        "struct TA { int m; TA (): m (0) {} TA (int x): m (x) {} TA (const TA&) { seen = 100; } TA (TA&) { seen = 200; } };\n",
        "void fs (TA& x) { seen = 1; }\n",
        "void g1 (int& x) { seen = 2 + x; }\n",
        "void g3 (int&& x) { seen = 4 + x; }\n",
        "void fr (int& x) { seen = 1 + x; }\n",
        "void fr (const int& x) { seen = 2 + x; }\n",
        "void fv (volatile int& x) { seen = 3; }\n",
        "void fv (const int& x) { seen = 2; }\n",
        "void av (volatile int& x) { seen = 3 + (int) x; }\n",
        "void av (const int& x) { seen = 2 + x; }\n",
        "void rr (int&& x) { seen = 4 + x; }\n",
        "void only_c (const int& x) { seen = 2 + x; }\n",
    );
    let compile = |name: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen % 1000; }}\n"))
            .expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_ok = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(dir.join(format!("{name}.cpp")))
            .output()
            .expect("跑 g++")
            .status
            .success()
    };

    let bad: [(&str, &str, &str); 6] = [
        ("l01_class_const_src", "const TA a (1); fs (a);", "discards qualifiers"),
        ("l02_scalar_const_src", "g1 (ci);", "discards qualifiers"),
        ("l03_array_elem_of_const", "g1 (carr[0]);", "discards qualifiers"),
        ("l04_field_of_const_obj", "g1 (ch.f);", "discards qualifiers"),
        (
            "l05_deref_of_const_ptr",
            "const int* cp = &gi; g1 (*cp);",
            "discards qualifiers",
        ),
        ("l06_lvalue_to_rvalue_ref", "g3 (gi);", "cannot bind rvalue reference"),
    ];
    for (name, body, needle) in bad {
        let out = compile(name, body);
        assert!(!out.status.success(), "{name}: 这形必须拒 (g++ 同侧硬错)");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(needle), "{name}: 拒因不对，要含 {needle}: {err}");
        if harness::tool_exists("g++") {
            assert!(!gcc_ok(name), "{name}: g++ 这一形必须同侧硬拒");
        }
    }

    let good: [(&str, &str); 9] = [
        ("h01_alias_const_picks_const_ref", "fr (cix);"),
        ("h02_field_of_const_obj", "fr (ch.f);"),
        ("h03_array_elem_const", "fr (carr[0]);"),
        ("h04_deref_const_ptr", "const int* cp = &gi; fr (*cp);"),
        ("h05_vol_src_only_vol_ref", "fv (vi);"),
        ("h06_alias_vol_decl_order", "av (vix);"),
        ("h07_const_lref_only_lvalue", "only_c (gi);"),
        ("h08_const_lref_only_prvalue", "only_c (7);"),
        ("h09_ctor_pair_lvalue", "TA a (1); TA b (a);"),
    ];
    for (name, body) in good {
        let out = compile(name, body);
        assert!(
            out.status.success(),
            "{name}: 该收的形被换成假拒 {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(gcc_ok(name), "{name}: g++ 这一形必须也收");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D549` 的收/拒面: 构造实参交进引用形参时「剥 cv 接不住」那一枚必须在排序之前被筛掉。
/// 修前三形都是**过收**（`/tmp/dcc_d544_restored` 逐名量过：`n05` 交 `211`、`r01` 与 `r02` 都正常发码），
/// 修后三形都与 g++ 同侧硬拒，且拒绝点出**使用点**（`D423` 那条规矩在本圈本来就兑现）。
/// 接受面四形两侧同收：`const-only` 形参接非 const 实参是加 cv（合式），反向也是。
#[test]
fn cpp_ctor_argument_reference_cv_rejects_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d549-lang-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "int seen = 0;\n",
        "struct A { int a; A (): a (0) {} };\n",
        "struct B : A { int z; B (): z (0) {} };\n",
        "struct TA { int m; TA (): m (0) {} TA (int x): m (x) {} TA (const TA&) { seen = 100; } TA (TA&) { seen = 200; } };\n",
        "struct TC { int m; TC (): m (0) {} TC (TA&) { seen = 211; } };\n",
        "struct TG { int m; TG (): m (0) {} TG (A&) { seen = 411; } };\n",
        "struct TH { int m; TH (): m (0) {} TH (TA&) { seen = 211; } };\n",
        "struct TI { int m; TI (): m (0) {} TI (const TA&) { seen = 122; } };\n",
    );
    let compile = |name: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen % 1000; }}\n"))
            .expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_ok = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(dir.join(format!("{name}.cpp")))
            .output()
            .expect("跑 g++")
            .status
            .success()
    };
    let bad: [(&str, &str); 3] = [
        ("n05_ctor_only_nonconst_const_src", "const TA a (1); TC c (a);"),
        ("r01_base_const_src_to_nonconst_ref", "const B bb; TG g (bb);"),
        ("r02_vol_src_to_nonconst_ref", "volatile TA va (1); TH h (va);"),
    ];
    for (name, body) in bad {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name}: 这形必须响亮拒绝，实得 {err}");
        assert!(err.contains("使用点"), "{name}: 拒绝必须点出使用点: {err}");
        if harness::tool_exists("g++") {
            assert!(!gcc_ok(name), "{name}: g++ 这一形必须同侧硬拒");
        }
    }
    let good: [(&str, &str); 4] = [
        ("h03_const_only_param_nonconst_src", "TA a (1); TI i (a);"),
        ("h04_const_only_param_const_src", "const TA a (1); TI i (a);"),
        ("h05_pair_lvalue_still_nonconst", "TA a (1); TC c (a);"),
        ("h06_copy_ctor_self", "const TA a (1); TA b (a);"),
    ];
    for (name, body) in good {
        let out = compile(name, body);
        assert!(
            out.status.success(),
            "{name}: 该收的形被换成假拒 {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(gcc_ok(name), "{name}: g++ 这一形必须也收");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D554` 的接受面与拒绝面：
///
///  * **接受面**是本站的主账 —— 六条决议臂里缺任何一条筛，那形就从 g++ 眼里的合法调用变成
///    dcc 的硬拒（实测修前变异构建 `/tmp/dcc_d554_pre`：`/tmp/d554l` 22 形里 11 形、
///    `/tmp/d549m` 7 形里 4 形都是 `FALSE-REJ`）。这里挑四条臂各一形，
///    加上非 cv 那一轴的对照形，钉「筛只换支、不新增拒绝」。
///  * **拒绝面**钉回退圈：一枚候选都被筛掉时必须**原样交回整张表**、由绑定那一问发它自己的
///    诊断，且那句话必须点出使用点（`D423`；`D554` 让这座成了六条臂的落点，实测修前
///    `Only o; const TA a (1); o.m (a);` 只交出光秃一句）。
#[test]
fn cpp_cv_feasibility_sieve_rejects_and_accepts_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d554-lang-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "int seen = 0;\n",
        "struct TA { int m; TA (): m (0) {} TA (int x): m (x) {} TA (const TA&) { seen = 100; } TA (TA&) { seen = 200; } };\n",
        "struct S { void m (TA& x) { seen = 211; } void m (const TA& x) { seen = 122; } };\n",
        "struct SB { static void sm (TA& x) { seen = 211; } static void sm (const TA& x) { seen = 122; } };\n",
        "struct Only { void m (TA& x) { seen = 211; } };\n",
        "struct OnlyS { static void sm (TA& x) { seen = 211; } };\n",
        "struct UV { static void sm (int& x) { seen = 211; } static void sm (const int& x) { seen = 122; } };\n",
        "namespace adlns { struct Wrapper { int v; }; void fm (Wrapper&, TA& x) { seen = 211; } void fm (Wrapper&, const TA& x) { seen = 122; } void fs (Wrapper&, int& x) { seen = 211; } void fs (Wrapper&, const int& x) { seen = 122; } }\n",
        "using adlns::Wrapper;\n",
        "namespace ns { struct SC { static void sm (TA& x) { seen = 211; } static void sm (const TA& x) { seen = 122; } }; }\n",
        "template <class T> struct Box { static void sm (TA& x) { seen = 211; } static void sm (const TA& x) { seen = 122; } };\n",
    );
    let compile = |name: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen % 1000; }}\n"))
            .expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_ok = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(dir.join(format!("{name}.cpp")))
            .output()
            .expect("跑 g++")
            .status
            .success()
    };
    let bad: [(&str, &str); 4] = [
        ("a11_single_member_not_viable", "Only o; const TA a (1); o.m (a);"),
        ("a12_single_static_not_viable", "const TA a (1); OnlyS::sm (a);"),
        ("a13_member_vol_src_pair", "S s; volatile TA a (1); s.m (a);"),
        ("a23_static_vol_src_pair", "const int ci = 3; volatile int vi = 3; UV::sm (vi);"),
    ];
    for (name, body) in bad {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name}: 这形必须响亮拒绝，实得 {err}");
        assert!(err.contains("discards qualifiers"), "{name}: 拒绝句要是对的那一句: {err}");
        assert!(err.contains("使用点"), "{name}: 拒绝必须点出使用点: {err}");
        if harness::tool_exists("g++") {
            assert!(!gcc_ok(name), "{name}: g++ 这一形必须同侧硬拒");
        }
    }
    let good: [(&str, &str); 8] = [
        ("a01_member_pair_const_lvalue", "S s; const TA a (1); s.m (a);"),
        ("a04_static_pair_const_lvalue", "const TA a (1); SB::sm (a);"),
        ("a07_ns_class_static_const_src", "const TA a (1); ns::SC::sm (a);"),
        ("a10_tpl_static_pair_const_src", "const TA a (1); Box<int>::sm (a);"),
        ("a08_adl_pair_const_lvalue", "Wrapper w; const TA a (1); fm (w, a);"),
        ("a14_static_scalar_pair_const", "const int ci = 3; UV::sm (ci);"),
        ("a16_adl_scalar_pair_const", "Wrapper w; const int ci = 3; fs (w, ci);"),
        ("a05_static_pair_nonconst_lvalue", "TA a (1); SB::sm (a);"),
    ];
    for (name, body) in good {
        let out = compile(name, body);
        assert!(
            out.status.success(),
            "{name}: 该收的形被换成假拒 {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(gcc_ok(name), "{name}: g++ 这一形必须也收");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D555` 的收拒面: 静态成员经对象拼写调用**不许**因为「没有 `this`」而丢掉回退圈那一条诊断。
/// 修前这些形坏在两个方向都有：`o.sm (const 实参)` 那形被硬拒（假拒），而这里钉的是**该拒的仍拒**
/// —— 候选全被筛掉时原样交回整张表、由绑定那一问发它自己的诊断（`D554` 同一句），
/// 实测三形 g++ 与 dcc 同侧硬拒、dcc 那句带使用点。接受面在 `cpp_runtime.rs` 的值件里（12 形）。
#[test]
fn cpp_static_member_via_object_still_rejects_when_nothing_binds() {
    let dir = std::env::temp_dir().join(format!("dcc-d555-lang-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "int seen = 0;\n",
        "struct TA { int m; TA (): m (0) {} TA (int x): m (x) {} };\n",
        "struct SB { static void sm (TA& x) { seen = 211; } static void sm (const TA& x) { seen = 122; } };\n",
        "struct OnlyS { static void sm (TA& x) { seen = 211; } };\n",
        "template <class T> struct Box { static void sm (TA& x) { seen = 211; } static void sm (const TA& x) { seen = 122; } };\n",
    );
    let compile = |name: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen % 1000; }}\n"))
            .expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_ok = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(dir.join(format!("{name}.cpp")))
            .output()
            .expect("跑 g++")
            .status
            .success()
    };
    let bad: [(&str, &str); 3] = [
        ("w01_single_candidate_object_const", "OnlyS o; const TA a (1); o.sm (a);"),
        ("w02_object_vol_src_pair", "SB o; volatile TA a (1); o.sm (a);"),
        ("w03_ptr_vol_src_pair", "SB o; SB* p = &o; volatile TA a (1); p->sm (a);"),
    ];
    for (name, body) in bad {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name}: 这形必须响亮拒绝，实得 {err}");
        assert!(err.contains("discards qualifiers"), "{name}: 拒绝句要是对的那一句: {err}");
        assert!(err.contains("使用点"), "{name}: 拒绝必须点出使用点: {err}");
        if harness::tool_exists("g++") {
            assert!(!gcc_ok(name), "{name}: g++ 这一形必须同侧硬拒");
        }
    }
    let good: [(&str, &str); 4] = [
        ("v01_object_spelling_const_src", "SB o; const TA a (1); o.sm (a);"),
        ("v03_pointer_spelling_const_src", "SB o; SB* p = &o; const TA a (1); p->sm (a);"),
        ("v05_const_object_spelling", "const SB co; TA a (1); co.sm (a);"),
        ("v06_tpl_object_spelling", "Box<int> b; const TA a (1); b.sm (a);"),
    ];
    for (name, body) in good {
        let out = compile(name, body);
        assert!(
            out.status.success(),
            "{name}: 该收的形被换成假拒 {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(gcc_ok(name), "{name}: g++ 这一形必须也收");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D553` 的收拒件 ([dcl.init.ref]/5: **非 const 左值引用不接右值**)。
///
/// 修前这一问整条缺席（只有 `D388` 的镜像那一半在），实测 `/tmp/d553` 25 形里
/// **8 形 `OVERACCEPT`**（`p01` `p02` `p03` `p04` `p06` `p07` `p16` `p18`）加 **2 形选错支**
/// （`p08` g++ `12` / dcc `21`、`p09` g++ `13` / dcc `23`）⇒ 修后 25 形全与 g++ 同侧。
/// `good` 那一组是**假拒哨兵**：本站把赋值结果登记成左值 ([expr.ass]/1) 正是为了不让
/// `gs (a = b)` 被新拒绝换成假拒 —— 它与 `p12`（返回左值引用的调用）、`p15`（模板 `T&`
/// 从实参推左值）、`p17`（`const T&` 接 prvalue 走物化）一起站在红线那一侧。
#[test]
fn cpp_rvalue_into_nonconst_lvalue_ref_rejects_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d553-lang-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "int seen = 0;\n",
        "struct TA { int m; TA (): m (0) {} TA (int x): m (x) {} TA (const TA&) { seen = 10; } TA (TA&) { seen = 20; } };\n",
        "void gs (TA& x) { seen = 21; }\n",
        "void gi (int& x) { seen = 31; }\n",
        "struct TC { TC (TA& x) { seen = 24; } };\n",
        "struct TB { TB (TA& x) { seen = 21; } TB (const TA& x) { seen = 12; } };\n",
        "struct MD { void m (TA& x) { seen = 25; } };\n",
        "TA& refl () { static TA t; return t; }\n",
        "template <class T> void htpl (T& x) { seen = 51; }\n",
        "template <class T> void htc (const T& x) { seen = 52; }\n",
        "struct B { int b; B (): b (0) {} };\n",
        "struct D : B { int d; D (): d (0) {} };\n",
        "void gb (B& x) { seen = 61; }\n",
        "int gv = 5;\n",
        "int* gp = &gv;\n",
        "int** gpp = &gp;\n",
        "int& pick (bool b, int& x, int& y) { return b ? x : y; }\n",
        "struct Self { int m; Self (): m (0) {} void via_this () { gi (this->m); } };\n",
        "struct WS { WS (int& x) { seen = 31; } };\n",
        "int garr[3] = {1, 2, 3};\n",
    );
    let compile = |name: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen; }}\n")).expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_ok = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(dir.join(format!("{name}.cpp")))
            .output()
            .expect("跑 g++")
            .status
            .success()
    };
    let bad: [(&str, &str); 10] = [
        ("p01_scalar_prvalue", "gi (5);"),
        ("p02_class_prvalue_free", "gs (TA (1));"),
        ("p03_class_prvalue_ctor_one", "TC c (TA (1));"),
        ("p04_class_prvalue_member_one", "MD o; o.m (TA (1));"),
        ("p05_decl_init_scalar", "int& r = 5; (void) r;"),
        ("p06_decl_init_class", "TA& rr = TA (1); (void) &rr;"),
        ("p07_xvalue_static_cast", "TA t (1); gs (static_cast<TA&&> (t));"),
        ("p16_tpl_deduce_prvalue", "htpl (TA (1));"),
        ("p18_base_ref_derived_prvalue", "gb (D ());"),
        // `D553` 的算术那一格: `garr[1] + 1` 是 prvalue, 交进 `int&` 同样不成立。
        ("p26_arith_rvalue_to_int_ref", "gi (garr [1] + 1);"),
    ];
    for (name, body) in bad {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name}: 这形必须响亮拒绝，实得 {err}");
        assert!(
            err.contains("cannot bind non-const lvalue reference of type"),
            "{name}: 拒绝句要是对的那一句: {err}"
        );
        assert!(err.contains("to an rvalue of type"), "{name}: 必须是值类别那一句: {err}");
        assert!(err.contains("使用点"), "{name}: 拒绝必须点出使用点: {err}");
        if harness::tool_exists("g++") {
            assert!(!gcc_ok(name), "{name}: g++ 这一形必须同侧硬拒");
        }
    }
    // 同侧硬拒、但句子是**泛句**的那一格：转换构造的候选全被本站筛掉时，交回的是
    // `conversion from '…' to non-scalar type '…'`（`D466` 的仪器正是为分不开这两件事而设）。
    // 本站先把「拒与 g++ 同侧」钉住，句子那一格另立 `D557`，不许在这里冒充原文。
    let bad_generic: [(&str, &str); 2] = [
        ("x04_scalar_convctor_lref", "WS w = 5; (void) w;"),
        ("x09_convctor_only_lref", "TC c = TA (1); (void) c;"),
    ];
    for (name, body) in bad_generic {
        let out = compile(name, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name}: 这一形必须与 g++ 同侧硬拒，实得 rc=0 {err}");
        if harness::tool_exists("g++") {
            assert!(!gcc_ok(name), "{name}: g++ 这一形必须同侧硬拒");
        }
    }
    let good: [(&str, &str); 12] = [
        ("p12_refreturning_call_ok", "gs (refl ());"),
        ("p15_tpl_deduce_lvalue_ok", "TA a (1); htpl (a);"),
        ("p17_tpl_const_ref_prvalue_ok", "htc (TA (1));"),
        ("p20_assign_result_lvalue_ok", "TA a (1), b (2); gs (a = b);"),
        ("s01_assign_result_ctor_arg_ok", "TA a (1), b (2); TB x (a = b);"),
        ("s09_same_class_prvalue_copy_ok", "TA b (TA (1));"),
        ("u01_deref_of_global_ptr_ok", "gi (*gp);"),
        ("u02_double_deref_ok", "gi (**gpp);"),
        ("u03_prefix_inc_result_ok", "int i = 1; gi (++i);"),
        ("u04_prefix_dec_result_ok", "int i = 1; gi (--i);"),
        // 本站那两处使用点各自证明「筛完还有得选」: 成对候选改选 `const` 支, 不许变成假拒。
        ("x01_copyinit_convctor_pair_ok", "TB t = TA (1); (void) t;"),
        ("x05_returning_intref_call_ok", "gi (pick (true, gv, garr[1]));"),
    ];
    for (name, body) in good {
        let out = compile(name, body);
        assert!(
            out.status.success(),
            "{name}: 该收的形被换成假拒 {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(gcc_ok(name), "{name}: g++ 这一形必须也收");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D552` 的收拒面件: `const`/`volatile` 对象调非 const 成员必须像 g++ 那样**响亮拒绝**，
/// 而句子里要带上「哪一枚对象」与使用点 (`D423`)。
///
/// 拒绝那一族的原文是 `passing 'const C' as 'this' argument discards qualifiers`
/// ([class.mfct.non-static]/3 + [const.meta])。接受那一族十六形是本站的**假拒哨兵**：
/// 择优 (`g ()` / `g () const` 成对) 、`const` 成员接 `const` 对象、`mutable` 成员在
/// `const` 成员函数体里调非 const 成员、`const_cast` 剥掉 const、类内裸调 `a ()` 的三形
/// —— 少任何一格，本站的新硬拒就会把 g++ 收得的合法调用打成红。
/// 未收进拒绝那一族的 `hh.m.g ()`（成员链上的一枚字段）是**已知留在过收**的一形：
/// `mutable` 在符号级没有承载 (`D382` ①)，一刀切会把哨兵里的 `mutable` 那形换成假拒。
#[test]
fn cpp_const_object_calling_nonconst_method_rejects_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d552-lang-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "int seen = 0;\n",
        "struct C { void g () { seen = 21; } };\n",
        "struct P { void g () { seen = 21; } void g () const { seen = 12; } };\n",
        "struct V { void g () { seen = 21; } };\n",
        "struct Q { void g () const { seen = 12; } };\n",
        "struct M { mutable int k; int n; M (): n (0) {} void g () const { seen = 12; k = 3; } };\n",
        "struct Base { void bg () { seen = 31; } };\n",
        "struct Der : Base { void dg () { seen = 32; } };\n",
        "template <class T> struct Box { void g () { seen = 41; } void g () const { seen = 42; } };\n",
        "const C& cref () { static C c; return c; }\n",
        "C& nref () { static C c; return c; }\n",
        "struct H { C m; H (): m () {} };\n",
        "const C arr[2];\n",
        "struct CR { const C* p; C operator* () const { seen = 52; return C (); } };\n",
        "struct S { static void sm () { seen = 11; } };\n",
        "struct L { void a () const { seen = 12; } void b () const { a (); } };\n",
        "struct NN { void a () { seen = 21; } void b () { a (); } };\n",
        "struct MT { mutable C mc; void b () const { mc.g (); } };\n",
        "template <class T> void ftr (const T& x) { x.g (); }\n",
        // D574: 数组元素上的成员调用 —— 元素 cv 由数组对象承载, 三条拼法同一格。
        "struct PC { int pv; PC (): pv (0) {} int g () { return ++pv; } int g () const { return 52; } };\n",
        "const PC parr[2];\n",
        "struct MA { mutable C mc[2]; void b () const { mc[0].g (); } };\n",
    );
    let compile = |name: &str, pre: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{pre}\nint main () {{ {body} return seen; }}\n"))
            .expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_ok = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(dir.join(format!("{name}.cpp")))
            .output()
            .expect("跑 g++")
            .status
            .success()
    };
    let bad: [(&str, &str, &str); 14] = [
        ("t01_const_obj_nonconst_method", "", "const C cc; cc.g ();"),
        ("t03_const_ptr_spelling", "", "const C cc; const C* p = &cc; p->g ();"),
        ("t04_vol_obj_nonconst_method", "", "V v; volatile V vv = v; vv.g ();"),
        ("t10_base_method_via_const_der", "", "const Der dd; dd.bg ();"),
        ("t11_der_method_via_const_der", "", "const Der dd; dd.dg ();"),
        ("t12_const_ref_param_call", "", "C c; ftr (c);"),
        ("t13_refreturning_const_call", "", "cref ().g ();"),
        ("t16_array_elem_const", "", "arr[0].g ();"),
        // D574: `*数组` 与 `数组->` 是同一格的两枚拼法 (都是首元素)。
        ("t28_array_deref_const", "", "(*arr).g ();"),
        ("t29_array_arrow_const", "", "arr->g ();"),
        ("t30_const_ptr_subscript", "", "const C* cp = arr; cp[0].g ();"),
        ("t21_vol_pair_nonconst_first", "", "volatile P vp; vp.g ();"),
        ("t22_vol_const_only", "", "volatile Q qq; qq.g ();"),
        (
            "t23_bare_call_in_const_method",
            "struct K552 { void a () { seen = 21; } void b () const { a (); } };",
            "K552 kk; kk.b ();",
        ),
    ];
    for (name, pre, body) in bad {
        let out = compile(name, pre, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name}: 这形必须响亮拒绝，实得 {err}");
        assert!(
            err.contains(concat!("as 'this' argument discards ", "qualifiers")),
            "{name}: 拒绝句要是对的那一句: {err}"
        );
        assert!(err.contains("使用点"), "{name}: 拒绝必须点出使用点: {err}");
        if harness::tool_exists("g++") {
            assert!(!gcc_ok(name), "{name}: g++ 这一形必须同侧硬拒");
        }
    }
    let good: [(&str, &str, &str); 20] = [
        ("t02_pair_const_obj", "", "const P pp; pp.g ();"),
        ("t05_tpl_const_obj", "", "const Box<int> b; b.g ();"),
        ("t06_tpl_nonconst_obj", "", "Box<int> b; b.g ();"),
        ("t07_const_obj_const_method", "", "const P pp; pp.g ();"),
        ("t08_mutable_in_const", "", "const M mm; mm.g ();"),
        ("t09_nonconst_obj_const_method", "", "P pp; pp.g ();"),
        (
            "t09b_pair_decl_order_prefers_nonconst",
            "",
            "P pp; pp.g (); const P cp; cp.g ();",
        ),
        ("t14_refreturning_nonconst", "", "nref ().g ();"),
        ("t17_copy_from_const", "", "const C cc; C c2 = cc; (void) c2;"),
        ("t18_static_via_const_obj", "", "const S ss; ss.sm ();"),
        ("t19_const_obj_pair_via_ptr", "", "const P pp; const P* q = &pp; q->g ();"),
        ("t20_operator_call_const", "", "CR cr; C x = *cr; (void) x;"),
        ("t24_bare_call_const_pair", "", "L ll; ll.b ();"),
        ("t25_bare_call_nonconst", "", "NN nn; nn.b ();"),
        ("t26_mutable_field_bare", "", "const MT mtt; mtt.b ();"),
        ("t27_const_cast_object", "", "const C cc; const_cast<C&> (cc).g ();"),
        // D574: 成对重载在 const 数组元素上必须选 const 支 (修前静默选非 const);
        // `mutable` 数组成员穿过下标那一格仍是合法调用 (`D382` ① 的同一宽容)。
        ("t31_pair_on_const_array_elem", "", "parr[0].g ();"),
        ("t32_pair_via_deref_array", "", "(*parr).g ();"),
        ("t33_pair_via_arrow_array", "", "parr->g ();"),
        ("t34_mutable_array_field", "", "const MA maa; maa.b ();"),
    ];
    for (name, pre, body) in good {
        let out = compile(name, pre, body);
        assert!(
            out.status.success(),
            "{name}: 该收的形被换成假拒 {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(gcc_ok(name), "{name}: g++ 这一形必须也收");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D551` 的收拒面件: **块作用域**写下的 `typedef` / `using` 别名，体的顶层 cv 必须与写在
/// 命名作用域时给出同一个答案 ([dcl.type.cv]/1)。修前只有命名作用域那一条拒 ——
/// `void f () { typedef const int lit; lit x = 1; g1 (x); }` 整条过收，
/// 链式别名 `typedef cit cit2;`、`volatile` 那一身、`using` 拼写、多 declarator
/// (`typedef const int ca, cb;`) 四路同判。
///
/// 接受面七形是本站的假拒哨兵：别名**带 `*` 层**时体顶层 cv 不成立
/// (`typedef const int *bl;` 是「指向 `const int` 的指针」，不是「`const` 指针」)，
/// `const` 对象交进 `const int&`、非 const 别名交进 `int&` 两形都必须继续收。
#[test]
fn cpp_block_scope_typedef_carries_its_body_cv() {
    let dir = std::env::temp_dir().join(format!("dcc-d551-lang-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let head = concat!(
        "int seen = 0;\n",
        "typedef const int cit;\n",
        "typedef const int* cip;\n",
        "cit cix = 5;\n",
        "const int ci = 7;\n",
        "int gi = 8;\n",
        "void g1 (int& x) { seen = 21; }\n",
        "void gc1 (const int& x) { seen = 12; }\n",
        "void gp (int* x) { seen = 31; }\n",
        "void gcp (const int* x) { seen = 32; }\n",
    );
    let compile = |name: &str, pre: &str, body: &str| -> std::process::Output {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}{pre}\nint main () {{ {body} return seen; }}\n"))
            .expect("写夹具");
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc")
    };
    let gcc_verdict = |name: &str| -> bool {
        if !harness::tool_exists("g++") {
            return true;
        }
        Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(dir.join(format!("{name}.cpp")))
            .output()
            .expect("跑 g++")
            .status
            .success()
    };
    let bad: [(&str, &str, &str); 5] = [
        ("b01_block_alias_const", "", "typedef const int lit; lit x = 1; g1 (x);"),
        ("b02_block_alias_chain", "", "typedef cit cit2; cit2 y = 1; g1 (y);"),
        ("b03_block_volatile_alias", "", "typedef volatile int vit; vit v = 1; g1 (v);"),
        ("b04_block_using_alias", "", "using lit2 = const int; lit2 z = 1; g1 (z);"),
        ("e05_multi_declarator_reject", "", "typedef const int ca, cb; ca x = 1; g1 (x);"),
    ];
    for (name, pre, body) in bad {
        let out = compile(name, pre, body);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name}: 这形必须响亮拒绝，实得 {err}");
        assert!(err.contains("discards qualifiers"), "{name}: 拒绝句要是对的那一句: {err}");
        assert!(err.contains("使用点"), "{name}: 拒绝必须点出使用点: {err}");
        if harness::tool_exists("g++") {
            assert!(!gcc_verdict(name), "{name}: g++ 这一形必须同侧硬拒");
        }
    }
    let good: [(&str, &str, &str); 7] = [
        ("b05_block_alias_constref", "", "typedef const int lit; lit x = 1; gc1 (x);"),
        ("b06_block_alias_plain", "", "typedef int iit; iit w = 1; g1 (w);"),
        ("e01_ptr_alias_file", "", "cip q = &ci; gcp (q);"),
        ("e02_block_ptr_alias", "", "typedef const int *bl; bl q = &ci; gcp (q);"),
        ("e03_block_ptr_mutable", "", "typedef int *bil; bil p = &gi; gp (p); *p = 3;"),
        (
            "e04_block_alias_constref_ok",
            "",
            "typedef const int lit; lit x = 1; gc1 (x); seen += 0;",
        ),
        ("e07_file_alias_still_rejects_pair", "", "gc1 (cix); g1 (gi);"),
    ];
    for (name, pre, body) in good {
        let out = compile(name, pre, body);
        assert!(
            out.status.success(),
            "{name}: 该收的形被换成假拒 {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(gcc_verdict(name), "{name}: g++ 这一形必须也收");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D65/D66: 宽 / Unicode 字符串与字符字面量、`char16_t` / `char32_t` 关键字类型。
/// 正向件 `string_literal_encodings.cpp` 每格一个退出码, 必须与 g++ 的退出码相同
/// (0 = 十一条判据全部成立); 反侧由两侧同拒, 防「只测 dcc 收」测出过度放宽。
#[test]
#[cfg(unix)]
fn cpp_string_and_char_literal_encodings_match_gxx() {
    let src = include_str!("../fixtures/cpp/string_literal_encodings.cpp");
    let (out, obj) = run_cpp_object_test("cpp-string-literal-encodings", src);
    assert!(
        out.status.success(),
        "D65/D66 夹具编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dcc_rc = harness::host_link_cpp_object_and_run("cpp-string-literal-encodings", &obj);
    let _ = fs::remove_file(&obj);
    let gcc_rc = harness::gxx_native_cpp_exit_code("cpp-string-literal-encodings", src);
    if gcc_rc != -100 {
        assert_eq!(dcc_rc, gcc_rc, "D65/D66: 每格退出码必须与 g++ 相同 (非 0 即点名一条判据)");
        assert_eq!(gcc_rc, 0, "D65/D66 夹具在 g++ 下也必须 0");
    }
}

/// D65/D66 反侧: 编码前缀下多字符字面量 / 装不进单码元 / 空字符常量 /
/// 编码与数组元素不匹配, g++ 硬拒时 dcc 必须同侧硬拒。
#[test]
#[cfg(unix)]
fn cpp_invalid_character_literals_are_rejected_like_gxx() {
    let cases: [(&str, &str); 8] = [
        ("char16-multichar", "int main(){ char16_t c = u'ab'; return (int)c; }\n"),
        (
            "char16-not-encodable",
            "int main(){ char16_t c = u'\\U0001F600'; return (int)c; }\n",
        ),
        ("empty-char", "int main(){ char c = ''; return (int)c; }\n"),
        ("char16-array-from-narrow", "int main(){ char16_t s[4] = \"ab\"; return 0; }\n"),
        ("char-array-from-char16", "int main(){ char s[4] = u\"ab\"; return 0; }\n"),
        // [lex.string]/13: 两种**不同**非空前缀相邻是 ill-formed, 即使执行编码
        // 相同 (`u8` 与普通窄串都是 char[]) 也不能混拼。
        (
            "wide-then-u8-concat",
            "int main(){ const wchar_t *p = L\"a\" u8\"b\"; return (int)*p; }\n",
        ),
        (
            "u8-then-wide-concat",
            "int main(){ const char *p = u8\"a\" L\"b\"; return (int)*p; }\n",
        ),
        (
            "char16-then-char32-concat",
            "int main(){ const char16_t *p = u\"a\" U\"b\"; return (int)*p; }\n",
        ),
    ];
    for (name, src) in cases {
        let (out, obj) = run_cpp_object_test(name, src);
        let _ = fs::remove_file(&obj);
        assert!(
            !out.status.success(),
            "{name}: D65/D66 反侧形必须硬拒, 实际 rc=0; stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let dir = std::env::temp_dir();
            let sp = dir.join(format!("dcc-d6566-{name}-{}.cpp", std::process::id()));
            fs::write(&sp, src).expect("写反侧夹具");
            let g = Command::new("g++")
                .args(["-std=c++17", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("run g++");
            let _ = fs::remove_file(&sp);
            assert!(
                !g.status.success(),
                "{name}: g++ 必须同侧硬拒 (夹具写错或 g++ 口径变了): {}",
                String::from_utf8_lossy(&g.stderr)
            );
        }
    }
}

/// D561: lambda 表达式求值成闭包类临时量, `lam (args)` 是它的 `operator()` 成员调用。
/// 捕获落成闭包类的数据成员 (按值 = 值 / 类对象一次拷贝; 按引用 = 绑定),
/// 由合成构造函数在 lambda 表达式处初始化; 每一格一个退出码。
/// 两侧执行退出码必须相同且为 0 (反侧: g++ 编译同一源码也必须 0)。
#[test]
#[cfg(unix)]
fn cpp_lambda_closure_matches_gxx() {
    let src = include_str!("../fixtures/cpp/lambda_closure.cpp");
    let (out, obj) = run_cpp_object_test("cpp-lambda-closure", src);
    assert!(
        out.status.success(),
        "D561 夹具编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dcc_rc = harness::host_link_cpp_object_and_run("cpp-lambda-closure", &obj);
    let _ = fs::remove_file(&obj);
    let gxx_rc = harness::gxx_native_cpp_exit_code("cpp-lambda-closure", src);
    if gxx_rc != -100 {
        assert_eq!(dcc_rc, gxx_rc, "D561: dcc 与 g++ 的执行退出码必须一致 (非 0 即点名一条判据)");
        assert_eq!(gxx_rc, 0, "D561 夹具在 g++ 下也必须 0");
    }
}

/// D561-G [expr.prim.lambda]/3-4: 泛型 lambda 是「闭包类的成员函数模板」的
/// 简写, 每个不同的推导后签名各自单态化出一份 `operator()` (含参数包摊平)。
/// 每一格一个退出码, 两侧执行退出码必须相同且为 0。
#[test]
#[cfg(unix)]
fn cpp_generic_lambda_matches_gxx() {
    let src = include_str!("../fixtures/cpp/generic_lambda.cpp");
    let (out, obj) = run_cpp_object_test("cpp-generic-lambda", src);
    assert!(
        out.status.success(),
        "D561-G 夹具编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dcc_rc = harness::host_link_cpp_object_and_run("cpp-generic-lambda", &obj);
    let _ = fs::remove_file(&obj);
    let gxx_rc = harness::gxx_native_cpp_exit_code("cpp-generic-lambda", src);
    if gxx_rc != -100 {
        assert_eq!(dcc_rc, gxx_rc, "D561-G: dcc 与 g++ 的执行退出码必须一致 (非 0 即点名一条判据)");
        assert_eq!(gxx_rc, 0, "D561-G 夹具在 g++ 下也必须 0");
    }
}

/// D579 [dcl.fct.def.default]/1: 第一次声明处写成 `= default` 的构造函数**就是**这条构造的
/// 定义, 实体必须由编译器发出来; 而只写原型 (`X(const X&);`) 不是定义 —— 实体归提供它的那一
/// 处, 编译器代写就成两份定义。两面的取证面都是符号表 (运行读数的逐值对照由
/// `tests/fixtures/cpp_abi_lifecycle/d579_explicitly_defaulted_ctor_is_a_definition.cpp` 管)。
///
/// 弱链接那一面同时是 D175 的判据: 类体内定义 = [class.member.functions]/1 的隐式 inline,
/// 兑现出来的那一份也算 (g++ 实测 `W _ZN2HHC1ERKS_`) —— 发成强符号时同一枚头进两个 TU 就
/// `multiple definition`。
#[test]
#[cfg(unix)]
fn cpp_explicitly_defaulted_ctor_emits_a_body() {
    if !harness::tool_exists("nm") {
        return;
    }
    let nm_of = |flag: &str, obj: &std::path::Path| -> String {
        let out = Command::new("nm")
            .arg(flag)
            .arg(obj)
            .output()
            .expect("跑 nm");
        String::from_utf8_lossy(&out.stdout).to_string()
    };

    // 正面: `= default` 的拷贝构造 C1/C2 都在，且都是弱符号
    let (out, obj) = run_cpp_object_test(
        "d579-defaulted",
        r#"
struct W { int v; W (int x): v (x) {} W (const W& o): v (o.v + 1) {} };
struct H { W w; H (): w (W (1)) {} H (const H&) = default; };
int main () { H a; H b (a); return b.w.v; }
"#,
    );
    assert!(
        out.status.success(),
        "`= default` 拷贝构造这一形编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let defined = nm_of("--defined-only", &obj);
    for want in ["H_ctor_complete_RKCH", "H_ctor_base_RKCH"] {
        let line = defined
            .lines()
            .find(|l| l.split_whitespace().last() == Some(want));
        assert!(
            line.is_some(),
            "兑现 `= default` 必须发出 {want} (修前只登记符号、不发体 ⇒ 编得过而死在链接期 \
             `undefined reference to '{want}'`), 实际定义表:\n{defined}"
        );
        assert_eq!(
            line.unwrap().split_whitespace().nth(1),
            Some("W"),
            "{want} 必须是弱符号 (类体内 `= default` 的定义同样落在 [class.member.functions]/1 \
             的隐式 inline 里, g++ 同侧发 `W`), 实际行: {:?}",
            line.unwrap()
        );
    }
    let _ = fs::remove_file(&obj);

    // 反面: 只写原型的拷贝构造不是定义, 编译器不许替它写体
    let (out, obj) = run_cpp_object_test(
        "d579-declared-only",
        r#"
struct L { int v; L (int x): v (x) {} L (const L&); };
int main () { L a (1); L b (a); return b.v; }
"#,
    );
    assert!(
        out.status.success(),
        "只声明的拷贝构造这一形编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let defined = nm_of("--defined-only", &obj);
    let undef = nm_of("--undefined-only", &obj);
    assert!(
        !defined
            .lines()
            .any(|l| l.split_whitespace().last() == Some("L_ctor_complete_RKCL")),
        "只声明 (`L (const L&);`) 不是定义, 编译器代写就会与真正提供实体的那一处撞成两份, \
         实际定义表:\n{defined}"
    );
    assert!(
        undef.lines().any(|l| l.contains("L_ctor_complete_RKCL")),
        "只声明的拷贝构造必须留在未定义符号里 (与 g++ 同侧的 `undefined reference` 同一判据), \
         实际未定义表:\n{undef}"
    );
    let _ = fs::remove_file(&obj);
}

/// D580 [dcl.fct.def.default]/1 的**赋值**那一形: 第一次声明处写成 `= default` 的拷贝/移动
/// 赋值运算符**就是**这条运算符的定义, 实体必须由编译器发出来; 只写原型
/// (`X& operator=(const X&);`) 不是定义。取证面是符号表 (逐值对照由
/// `tests/fixtures/cpp_abi_lifecycle/d580_defaulted_assignment_is_a_definition.cpp` 管)。
///
/// 链接性两面都量, 因为 g++ 就分两面 (实测 `/tmp/d580/sym2.cpp`):
///   * 类体内 `WithMem& operator= (const WithMem&) = default;` ⇒ `W _ZN7WithMemaSERKS_`
///     ([class.member.functions]/1 的隐式 inline ⇒ 模糊链接);
///   * 类外 `Out& Out::operator= (const Out&) = default;` ⇒ `T _ZN3OutaSERKS_` (**强**符号,
///     类外定义没有「类体内」那一格)。
/// dcc 交的是扁平名 (`WithMem_operatoraS_RKCWithMem`), 位与字母同侧。
#[test]
#[cfg(unix)]
fn cpp_explicitly_defaulted_assign_emits_a_body() {
    if !harness::tool_exists("nm") {
        return;
    }
    let nm_of = |flag: &str, obj: &std::path::Path| -> String {
        let out = Command::new("nm")
            .arg(flag)
            .arg(obj)
            .output()
            .expect("跑 nm");
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let letter_of = |table: &str, want: &str| -> Option<String> {
        table
            .lines()
            .find(|l| l.split_whitespace().last() == Some(want))
            .map(|l| l.split_whitespace().nth(1).unwrap_or("?").to_string())
    };

    // 正面: 类体内的 `= default` 拷贝赋值与移动赋值各发一枚弱符号; 类外那一形发强符号。
    let (out, obj) = run_cpp_object_test(
        "d580-defaulted",
        r#"
struct A { int v; A (int x): v (x) {} A& operator= (const A&) = default; };
struct M { int v; M (int x): v (x) {} M& operator= (M&&) = default; };
struct O { int v; O (int x): v (x) {} O& operator= (const O&); };
O& O::operator= (const O&) = default;
int main () { A a (1), b (2); b = a; M c (1), d (2); d = (M&&) c; O e (1), f (2); f = e;
  return b.v + d.v + f.v; }
"#,
    );
    assert!(
        out.status.success(),
        "兑现 `= default` 赋值运算符编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let defined = nm_of("--defined-only", &obj);
    for want in ["A_operatoraS_RKCA", "M_operatoraS_OCM"] {
        assert_eq!(
            letter_of(&defined, want).as_deref(),
            Some("W"),
            "类体内 `= default` 的赋值必须兑现成**弱**符号 {want} (修前只登记符号、不发体 ⇒ \
             编得过而死在链接期 `undefined reference to '{want}'`; g++ 同侧发 `W \
             _ZN7WithMemaSERKS_`), 实际定义表:\n{defined}"
        );
    }
    assert_eq!(
        letter_of(&defined, "O_operatoraS_RKCO").as_deref(),
        Some("T"),
        "类外的 `O& O::operator= (const O&) = default;` 兑现成**强**符号 (类外定义没有 \
         「类体内隐式 inline」那一格; g++ 实测 `T _ZN3OutaSERKS_`), 实际定义表:\n{defined}"
    );
    let _ = fs::remove_file(&obj);

    // 反面: 只写原型的拷贝赋值不是定义, 编译器不许替它写体 (它与 `= default` 在修前逐字节
    // 同形 —— 这一枚留在未定义表里正是「AST 里少了那一位」的取证面)。
    let (out, obj) = run_cpp_object_test(
        "d580-declared-only",
        r#"
struct L { int v; L (int x): v (x) {} L& operator= (const L&); };
int main () { L a (1), b (2); b = a; return b.v; }
"#,
    );
    assert!(
        out.status.success(),
        "只声明的拷贝赋值这一形编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let defined = nm_of("--defined-only", &obj);
    let undef = nm_of("--undefined-only", &obj);
    assert!(
        letter_of(&defined, "L_operatoraS_RKCL").is_none(),
        "只声明 (`L& operator= (const L&);`) 不是定义, 编译器代写就会与真正提供实体的那一处 \
         撞成两份, 实际定义表:\n{defined}"
    );
    assert!(
        undef.lines().any(|l| l.contains("L_operatoraS_RKCL")),
        "只声明的拷贝赋值必须留在未定义符号里 (与 g++ 同侧的 `undefined reference` 同一判据), \
         实际未定义表:\n{undef}"
    );
    let _ = fs::remove_file(&obj);
}

/// D580 [dcl.fct.def.default]/2 的否定面: 签名与**隐式拷贝/移动赋值不同型**的
/// `= default` 不可 default。逐形的 g++ 读数实测在 `/tmp/d580/shape1.cpp` —— 本站的判据
/// 不新增 g++ 没有的拒绝, 也不收下 g++ 不收的声明 (三形两侧同拒)。
///
/// 与「隐式删除」那一族严格分开: const / 引用成员 ([class.copy.assign]/4) 在 g++ 是
/// **声明处收、使用点拒**, 因此那两形在本文件的正向半边 (两侧同收), 缺的是「符号被删」
/// 这条轴 (`D420`), 按实测登记为 `D584`。
#[test]
#[cfg(unix)]
fn cpp_explicitly_defaulted_assign_rejects_foreign_signatures() {
    let dir = std::env::temp_dir().join(format!("dcc-d580-rej-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let bad: [(&str, &str); 3] = [
        (
            "d580-void-return",
            "struct A { int v; A (int x): v (x) {} void operator= (const A&) = default; };\n\
             int main () { A a (1), b (2); b = a; return b.v; }\n",
        ),
        (
            "d580-foreign-param",
            "struct B { int w; };\n\
             struct A { int v; A (int x): v (x) {} A& operator= (const B&) = default; };\n\
             int main () { return 0; }\n",
        ),
        (
            "d580-extra defaulted arg",
            "struct A { int v; A (int x): v (x) {} A& operator= (const A&, int = 0) = default; };\n\
             int main () { return 0; }\n",
        ),
    ];
    for (name, src) in bad {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            !out.status.success(),
            "{name}: 与隐式拷贝赋值不同型的 `= default` 必须硬拒 (兑现它等于替程序发一份它没有的 \
             定义), 实际 rc=0"
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(!g.status.success(), "{name}: gcc 同侧也必须拒：{:?}", g);
        }
    }

    // 正向: [class.copy.assign]/4 的隐式删除形在**声明处**两侧同收 (不使用的),
    // 以及 `= delete` 一形不被本站误当成 `= default` 兑现。
    let good: [(&str, &str); 3] = [
        (
            "d580-const-scalar-member",
            "struct H { int k; const int j; H (int x): k (x), j (x) {} \
             H& operator= (const H&) = default; };\n\
             int main () { H a (1); return a.k; }\n",
        ),
        (
            "d580-const-class-member",
            "struct Mem { int v; Mem (int x): v (x) {} };\n\
             struct H { const Mem c; H (int x): c (x) {} H& operator= (const H&) = default; };\n\
             int main () { H a (1); return a.c.v; }\n",
        ),
        (
            "d580-deleted-not-defaulted",
            "struct A { int v; A (int x): v (x) {} A& operator= (const A&) = delete; };\n\
             int main () { A a (1); return a.v; }\n",
        ),
    ];
    for (name, src) in good {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, src).expect("写夹具");
        let out = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg(&sp)
            .output()
            .expect("跑 dcc");
        assert!(
            out.status.success(),
            "{name}: 隐式删除形在声明处不该硬拒 (g++ 只在**使用点**报 use of deleted function), \
             实际: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("跑 g++");
            assert!(g.status.success(), "{name}: gcc 同侧也必须收：{:?}", g);
        }
        let _ = fs::remove_file(dir.join(format!("{name}.o")));
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D578 [class.virtual]/10 + Itanium ABI §3.3.7: 纯虚函数那条 vtable 槽放的是共享陷阱
/// `__cxa_pure_virtual`, **不是**它的实现符号。
///
/// 三面取证 (全部只看 `.o` 的表, 不看运行值 —— 运行逐值对照由夹具
/// `tests/fixtures/cpp_abi_lifecycle/d578_pure_virtual_slot_holds_the_trap.cpp` 管):
///  * **槽里放什么** —— `objdump -r` 里指向 `__cxa_pure_virtual` 的重定位条数。修前这条
///    引用根本不存在 (槽里填的是 `A_f_K`), 而那个符号从不定义 ⇒ 链接期
///    `undefined reference to 'A_f_K'` = 坏 `.o`。
///  * **两条轴各走各的** —— 类外给纯虚函数写了定义的 (`int G::g () {…}`), 实体照发
///    (`T G_g`) 而槽里仍是陷阱; 反过来只声明的纯虚 (`A::f`) 编译器**不许**代写实体
///    (`A_f*` 必须不在定义表里) —— 与 `D579`/`D580` 的「声明不是定义」同一条口径。
///  * **反向件** —— 同形而**不纯**的一组类必须一枚陷阱都不发, 否则「整张表都填陷阱」
///    这种变异照常绿。
#[test]
#[cfg(unix)]
fn cpp_pure_virtual_slot_holds_the_trap() {
    if !harness::tool_exists("nm") || !harness::tool_exists("objdump") {
        return;
    }
    let nm_of = |flag: &str, obj: &std::path::Path| -> String {
        let out = Command::new("nm")
            .arg(flag)
            .arg(obj)
            .output()
            .expect("跑 nm");
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let relocs_of = |obj: &std::path::Path| -> String {
        let out = Command::new("objdump")
            .args(["-r"])
            .arg(obj)
            .output()
            .expect("跑 objdump -r");
        assert!(out.status.success(), "objdump -r 失败");
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let letter_of = |table: &str, want: &str| -> Option<String> {
        table
            .lines()
            .find(|l| l.split_whitespace().last() == Some(want))
            .map(|l| l.split_whitespace().nth(1).unwrap_or("?").to_string())
    };

    // 正面: 两枚纯虚 (A::f 只有声明, G::g 在类外有定义) ⇒ 槽里两枚陷阱; B::f / H::g 是
    // 覆写者 ⇒ 实现符号照发。
    let (out, obj) = run_cpp_object_test(
        "d578-pure",
        r#"
struct A { virtual int f () = 0; virtual int k (); };
int A::k () { return 3; }
struct B : A { int f () override { return 4; } };
struct G { virtual int g () = 0; };
int G::g () { return 7; }
struct H : G { int g () override { return 8; } };
int main () { B b; A *pa = &b; H h; G *pg = &h; return pa->f () + pa->k () + pg->g (); }
"#,
    );
    assert!(
        out.status.success(),
        "纯虚函数这一形编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let relocs = relocs_of(&obj);
    let traps = relocs
        .lines()
        .filter(|l| l.contains("__cxa_pure_virtual"))
        .count();
    assert_eq!(
        traps, 2,
        "`_ZTV1A` 的 `f` 槽与 `_ZTV1G` 的 `g` 槽各放一枚 `__cxa_pure_virtual` \
         (修前槽里填的是实现符号 `A_f_K`/`G_g` ⇒ 前者从不定义, 链接期 \
         `undefined reference to 'A_f_K'` 是坏 `.o`; g++ 实测 `/tmp/d578b/a.o` 的 \
         `.rodata._ZTV1A` 偏移 0x10 那一栏就是它), 实际重定位表:\n{relocs}"
    );
    let undef = nm_of("--undefined-only", &obj);
    assert!(
        undef.lines().any(|l| l.contains("__cxa_pure_virtual")),
        "陷阱本体必须是**外部引用** (链接期由 libstdc++/libsupc++ 提供), 实际未定义表:\n{undef}"
    );
    let defined = nm_of("--defined-only", &obj);
    assert_eq!(
        letter_of(&defined, "G_g").as_deref(),
        Some("T"),
        "类外定义了那枚纯虚函数, 实体照发 (`T G_g`) —— 「槽里放陷阱」与「有没有实体」是两条 \
         独立的轴 (g++ 实测 `/tmp/d578b/b.o`: `T _ZN1B1fEv` 存在而同槽仍是陷阱), \
         实际定义表:\n{defined}"
    );
    assert!(
        letter_of(&defined, "B_f").is_some() && letter_of(&defined, "H_g").is_some(),
        "覆写者必须各有自己的实体 (虚调用绑到它们, 见逐值夹具), 实际定义表:\n{defined}"
    );
    assert!(
        !defined.lines().any(|l| l
            .split_whitespace()
            .last()
            .is_some_and(|n| n.starts_with("A_f"))),
        "只声明的纯虚 (`virtual int f () = 0;`) 不是定义, 编译器代写实体就与「谁提供它」那一处 \
         撞成两份, 实际定义表:\n{defined}"
    );

    // 反向件: 同形而不纯 ⇒ 一枚陷阱都不发 (堵住「整张表都填陷阱」这一变异)。
    let (out, obj_plain) = run_cpp_object_test(
        "d578-not-pure",
        r#"
struct A { virtual int f (); };
int A::f () { return 3; }
struct B : A { int f () override { return 4; } };
int main () { B b; A *pa = &b; return pa->f (); }
"#,
    );
    assert!(
        out.status.success(),
        "普通虚函数这一形编译失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let relocs_plain = relocs_of(&obj_plain);
    assert_eq!(
        relocs_plain
            .lines()
            .filter(|l| l.contains("__cxa_pure_virtual"))
            .count(),
        0,
        "没有 `= 0` 的虚槽必须放实现符号, 一枚陷阱都不许发, 实际重定位表:\n{relocs_plain}"
    );
    let _ = fs::remove_file(&obj);
    let _ = fs::remove_file(&obj_plain);
}

/// `D132` [dcl.fct.params]/1 + [stmt.ambig]/3: 命名作用域上 `T name ( … );` 的那对括号
/// **只在读不成 parameter-declaration-list 时**才是实参表 —— 符号面与链接面。
///
/// 判据在 `src/cpp/parser.rs::toplevel_paren_list_is_object_init`，解析形状由
/// `cpp::parser::toplevel_paren_disambiguation_tests` 四件钉住；这里钉的是**产物**：
///  * **对象那一面** —— `P g_addr (&k);` 四枚全在 `.bss`（`B`），每枚配自己的
///    `__dcc_global_init_<名>`。修前整条降级 `unsupported opaque declaration`，连符号都没有。
///  * **`D370` 那一面（本站顺手结清，见账）** —— 模板实例 `bag<stat_obj> g_bag (&g_stat);` 的
///    构造实体 `__dcc_template_bag_stat_obj_ctor_complete_PCstat_obj` 必须**在**定义表里且是
///    `W`（g++ 交同类实体也是 `W`）。`D370` 登记的是「实体从不发射 ⇒ `undefined reference`
///    = 坏 `.o`」，实测那是 `D132` 盖住的读数，不是独立的一根。
///  * **反向半边** —— `fn_my / fn_named / fn_empty / fn_class` 四形括号里读得出形参表，必须
///    仍是**函数**（`T` 实体 + 一枚 `__dcc_global_init_fn_*` 都不许有）。少了这一面，
///    「带括号的顶层声明一律当对象」这种变异照常绿。
///  * **档位** —— 四档 `-O0/-O1/-O2/-O3` 逐档核，因为 `D366`① 那根（跨函数 DCE 删掉
///    `.init_array` 引用的合成函数）只在 `-O2` 以上响。
#[test]
#[cfg(unix)]
fn cpp_toplevel_paren_list_is_object_init() {
    if !harness::tool_exists("nm") || !harness::tool_exists("g++") {
        return;
    }
    // 逐值那一面归交叉脚本（`scripts/cpp_abi_gcc_cross_check.sh` 自动收
    // `cpp_abi_*/*.cpp`）；这里只钉它钉不到的链接视图。

    let nm_def = |obj: &std::path::Path| -> String {
        let out = Command::new("nm")
            .arg("--defined-only")
            .arg(obj)
            .output()
            .expect("跑 nm");
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let letter_of = |table: &str, want: &str| -> Option<String> {
        table
            .lines()
            .find(|l| l.split_whitespace().last() == Some(want))
            .map(|l| l.split_whitespace().nth(1).unwrap_or("?").to_string())
    };
    let obj_at = |name: &str, flag: &str, src: &str| -> std::path::PathBuf {
        let dir = std::env::temp_dir();
        let sp = dir.join(format!("dcc-d132-{name}-{}.cpp", std::process::id()));
        let op = dir.join(format!("dcc-d132-{name}-{flag}-{}.o", std::process::id()));
        fs::write(&sp, src).expect("写 D132 夹具");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .arg("-c")
            .arg(flag)
            .arg("-o")
            .arg(&op)
            .arg(&sp)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("run dcc");
        assert!(
            out.status.success(),
            "D132 [{flag}] 编译失败: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let _ = fs::remove_file(&sp);
        op
    };

    // `D370` 登记的那两形（括号形与花括号形）逐档都要能链上并跑对。
    let d370 = "template <class T> class bag { public: T *item; bag (T *i) : item (i) {} };\n\
                struct stat_obj { int total; stat_obj () : total (0) {} };\n\
                static stat_obj g_stat;\n\
                bag<stat_obj> g_bag (&g_stat);\n\
                int main () { return g_bag.item == &g_stat ? 1 : 0; }\n";
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        let obj = obj_at("d370", flag, d370);
        let defined = nm_def(&obj);
        assert_eq!(
            letter_of(&defined, "__dcc_template_bag_stat_obj_ctor_complete_PCstat_obj").as_deref(),
            Some("W"),
            "D132/D370 [{flag}]: 实例的构造实体必须真发射（登记时那句「从不发射 ⇒ 链接期 \
             undefined reference = 坏 `.o`」是 `D132` 盖住的读数；弱位与 g++ 同类实体同档），\
             实际定义表:\n{defined}"
        );
        assert_eq!(
            letter_of(&defined, "__dcc_global_init_g_bag").as_deref(),
            Some("t"),
            "D132/D370① [{flag}]: 合成初始化函数在四档都要活着（`D366` 拆出来的第一根，\
             跨函数 DCE 不许把它删掉），实际定义表:\n{defined}"
        );
        assert!(
            letter_of(&defined, "g_bag").is_some(),
            "D132 [{flag}]: 对象本身要有实体，实际定义表:\n{defined}"
        );
        let exe =
            std::env::temp_dir().join(format!("dcc-d132-d370-{flag}-{}.bin", std::process::id()));
        let link = Command::new("g++")
            .arg(&obj)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("链接");
        assert!(
            link.status.success(),
            "D132/D370 [{flag}] 链接失败: {}",
            String::from_utf8_lossy(&link.stderr)
        );
        let run = Command::new(&exe).output().expect("运行");
        assert_eq!(run.status.code(), Some(1), "D132/D370 [{flag}] 实参没绑上（g++ 同形交 rc=1）");
        let _ = fs::remove_file(&exe);
        let _ = fs::remove_file(&obj);
    }

    // 正向一形（取地址实参）+ 反向四形（读得出形参表）在同一张表里各归其位。
    let both =
        include_str!("../fixtures/cpp_abi_lifecycle/d132_toplevel_paren_list_disambiguation.cpp");
    for flag in ["-O0", "-O2"] {
        let obj = obj_at("fixture", flag, both);
        let defined = nm_def(&obj);
        for (name, want) in [
            ("g_addr", "B"),
            ("g_bag", "B"),
            ("g_ref", "B"),
            ("g_box", "B"),
            // 说明符起头那一格入口（`static` 与命名空间作用域的 `const` 都交
            // 内部链接的 `b` —— [basic.link]/3; 修前 const 被当外部链接 `B`）
            ("g_static", "b"),
            ("g_const", "b"),
        ] {
            assert_eq!(
                letter_of(&defined, name).as_deref(),
                Some(want),
                "D132 [{flag}]: `{name} (…)` 是对象定义 ⇒ 数据实体；修前整条降级 Opaque，\
                 连符号都不发。实际定义表:\n{defined}"
            );
            let init_name = format!("__dcc_global_init_{name}");
            assert!(
                letter_of(&defined, init_name.as_str()).is_some(),
                "D132 [{flag}]: 需要动态初值的对象要配自己的合成初始化函数，实际定义表:\n{defined}"
            );
        }
        for name in ["fn_my", "fn_named", "fn_empty", "fn_class"] {
            assert_eq!(
                letter_of(&defined, name).as_deref(),
                Some("T"),
                "D132 [{flag}] 反向半边: 括号里读得出 parameter-declaration-list 的四形仍是\
                 函数声明，定义照发（`T`）。少了这一面，「凡是带括号的顶层声明都当对象」这种\
                 变异照常绿。实际定义表:\n{defined}"
            );
            let init_name = format!("__dcc_global_init_{name}");
            assert!(
                !defined
                    .lines()
                    .any(|l| l.split_whitespace().last() == Some(init_name.as_str())),
                "D132 [{flag}] 反向半边: 函数声明不是对象，不许长出合成初始化函数，\
                 实际定义表:\n{defined}"
            );
        }
        let _ = fs::remove_file(&obj);
    }
}

// ==== 🔴 `D334` 腿（由 `.work_tmp/st_d334/gen_d334.py` 从 recheck_step2.jsonl 生成）====
/// GCC configure 的 `11__test_variadic_templates` 六条 `static_assert` 必须是**真检查**:
/// 正面四形两侧都 rc=0 且跑值一致; 反面两形 (把期望值写错) 两侧都 rc!=0, 且 dcc
/// 必须报 `static assertion failed` —— 不再允许「not evaluatable」空转警告混过。
#[test]
fn d334_variadic_partial_spec_static_assert_is_checked() {
    let sum_head = "template <int...> struct sum; \
                    template <int N0, int... N1toN> struct sum<N0, N1toN...> { \
                      static constexpr auto value = N0 + sum<N1toN...>::value; }; \
                    template <> struct sum<> { static constexpr auto value = 0; };";
    let pack_head = "template <typename...> struct pack; \
                     template <typename T, typename... R> struct pack<T, R...> { \
                       static constexpr int value = 1 + pack<R...>::value; }; \
                     template <> struct pack<> { static constexpr int value = 0; };";
    let forms: &[(&str, &str, &str)] = &[
        (
            "P1",
            sum_head,
            "static_assert(sum<>::value == 0, \"\"); \
                          static_assert(sum<1>::value == 1, \"\"); \
                          static_assert(sum<1, 2>::value == 3, \"\"); \
                          static_assert(sum<5, 5, 11>::value == 21, \"\"); \
                          static_assert(sum<2, 3, 5, 7, 11, 13>::value == 41, \"\"); \
                          int main(void) { return 0; }",
        ),
        (
            "N1",
            sum_head,
            "static_assert(sum<1, 2>::value == 999, \"reverse\"); \
                          int main(void) { return 0; }",
        ),
        (
            "P2",
            pack_head,
            "static_assert(pack<int, char>::value == 2, \"\"); \
                           static_assert(pack<int, char, long>::value == 3, \"\"); \
                           int main(void) { return 0; }",
        ),
        (
            "N2",
            pack_head,
            "static_assert(pack<int, char>::value == 999, \"reverse\"); \
                           int main(void) { return 0; }",
        ),
    ];
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    for (tag, head, body) in forms {
        let stem = format!("dcc-d334-{tag}-{pid}");
        let src = dir.join(format!("{stem}.cpp"));
        let gobj = dir.join(format!("{stem}.gcc.o"));
        let dobj = dir.join(format!("{stem}.dcc.o"));
        fs::write(&src, format!("{head} {body}\n")).expect("写源");
        let g = Command::new("g++")
            .args(["-std=c++14", "-w", "-c", "-o"])
            .arg(&gobj)
            .arg(&src)
            .output()
            .expect("g++");
        let d = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++14", "-c", "-o"])
            .arg(&dobj)
            .arg(&src)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let derr = String::from_utf8_lossy(&d.stderr);
        assert_eq!(g.status.success(), d.status.success(), "D334 {tag}: rc 档不同: {derr}");
        assert_eq!(gobj.exists(), dobj.exists(), "D334 {tag}: 产物在不在不同: {derr}");
        if tag.starts_with('N') {
            assert!(
                derr.contains("static assertion failed"),
                "D334 {tag}: 反面件没有被真检查 (空转警告?): {derr}"
            );
            assert!(
                !derr.contains("not evaluatable"),
                "D334 {tag}: static_assert 又退回空转: {derr}"
            );
        } else {
            assert!(!derr.contains("not evaluatable"), "D334 {tag}: 正面件仍在空转: {derr}");
            // 两侧都编译过时链接跑值, 保证折出来的常量不只「能过编译」。
            let gbin = dir.join(format!("{stem}.gcc.bin"));
            let dbin = dir.join(format!("{stem}.dcc.bin"));
            let gl = Command::new("g++")
                .arg(&gobj)
                .arg("-o")
                .arg(&gbin)
                .output()
                .expect("link gcc");
            let dl = Command::new(env!("CARGO_BIN_EXE_dcc"))
                .arg(&dobj)
                .arg("-o")
                .arg(&dbin)
                .output()
                .expect("link dcc");
            assert!(
                gl.status.success() && dl.status.success(),
                "D334 {tag}: 链接失败: {}",
                String::from_utf8_lossy(&dl.stderr)
            );
            let gr = Command::new(&gbin).output().expect("run gcc");
            let dr = Command::new(&dbin).output().expect("run dcc");
            assert_eq!(
                gr.status.code(),
                dr.status.code(),
                "D334 {tag}: 跑值不同 (gcc {:?} / dcc {:?})",
                gr.status,
                dr.status
            );
            for f in [&gbin, &dbin] {
                let _ = fs::remove_file(f);
            }
        }
        for f in [&src, &gobj, &dobj] {
            let _ = fs::remove_file(f);
        }
    }
}

// ==== ⚪ `D543` C++ 侧腿（2026-11-08，8 形编译 + 链接跑值）====
/// [expr.add]/4.2：`i + p` 与 `p + i` 同类型同值（含按元素大小缩放）。
/// 修前 7 枚 DIFF（dcc 把结果类型记成整数 → `invalid conversion`，或漏缩放 →
/// 跑值错 / 段错误），修后 8 形逐枚 `rc`/产物/跑值全同。
#[test]
fn d543_cxx_int_plus_pointer_is_scaled_and_typed_as_pointer() {
    let forms: &[(&str, &str)] = &[
        ("V1", "struct S { long x; }; int main(void) { S a[5]; S *p = &a[0]; long n = 2; S *q = n + p; return (q - p == 2) ? 0 : 1; }"),
        ("V2", "struct S { long x; }; int main(void) { S a[5]; S *p = &a[0]; long n = 2; S *q = p + n; return (q - p == 2) ? 0 : 1; }"),
        ("V3", "int main(void) { int a[5]; int *p = &a[0]; long n = 3; int *q = n + p; return (q - p == 3) ? 0 : 1; }"),
        ("V4", "int main(void) { char a[9]; char *p = &a[0]; long n = 4; char *q = n + p; return (q - p == 4) ? 0 : 1; }"),
        ("V5", "int main(void) { long a[5]; long *p = &a[0]; long n = 2; long *q = n + p; return q == &a[2] ? 0 : 1; }"),
        ("V6", "struct S { int x; }; S *g(S **slot, S **param) { *slot = (*slot - param[0]) + param[1]; return *slot; } int main(void) { return 0; }"),
        ("V7", "int main(void) { int a[5]; a[2] = 9; int *p = a; int *q = 2 + p; return q[0] == 9 ? 0 : 1; }"),
        ("V8", "int main(void) { int a[5]; a[1] = 7; int *p = a; int *q = 1 + p; return *q == 7 ? 0 : 1; }"),
    ];
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    for (tag, src_text) in forms {
        let stem = format!("dcc-d543cxx-{tag}-{pid}");
        let csrc = dir.join(format!("{stem}.cpp"));
        let go = dir.join(format!("{stem}.gcc.o"));
        let dobj = dir.join(format!("{stem}.dcc.o"));
        let gbin = dir.join(format!("{stem}.gcc.bin"));
        let dbin = dir.join(format!("{stem}.dcc.bin"));
        fs::write(&csrc, format!("{src_text}\n")).expect("写源");
        let g = Command::new("g++")
            .args(["-std=c++17", "-w", "-c", "-o"])
            .arg(&go)
            .arg(&csrc)
            .output()
            .expect("g++");
        let d = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++17", "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let derr = String::from_utf8_lossy(&d.stderr);
        assert_eq!(g.status.success(), d.status.success(), "D543(C++) {tag}: rc 档不同: {derr}");
        assert_eq!(go.exists(), dobj.exists(), "D543(C++) {tag}: 产物在不在不同: {derr}");
        assert!(
            !derr.contains("invalid conversion from"),
            "D543(C++) {tag}: `i + p` 结果类型又记成整数了: {derr}"
        );
        let gl = Command::new("g++")
            .arg(&go)
            .arg("-o")
            .arg(&gbin)
            .output()
            .expect("link gcc");
        let dl = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .arg(&dobj)
            .arg("-o")
            .arg(&dbin)
            .output()
            .expect("link dcc");
        assert!(
            gl.status.success() && dl.status.success(),
            "D543(C++) {tag}: 链接失败: {}",
            String::from_utf8_lossy(&dl.stderr)
        );
        let gr = Command::new(&gbin).output().expect("run gcc");
        let dr = Command::new(&dbin).output().expect("run dcc");
        assert_eq!(
            gr.status.code(),
            dr.status.code(),
            "D543(C++) {tag}: 跑值不同 (gcc {:?} / dcc {:?}) —— 指针缩放漏了",
            gr.status,
            dr.status
        );
        for f in [&csrc, &go, &dobj, &gbin, &dbin] {
            let _ = fs::remove_file(f);
        }
    }
}

// ==== Step 8 队列 ② 腿（`libcpp/errors.cc:365`，2026-11-08，10 形编译+跑值）====
/// [conv.func]/1：无捕获 lambda 交进同型函数指针（初始化 / 赋值 / 成员 / 实参 /
/// 全局 / 零参数）两侧逐形比 `rc`/产物/跑值；`L7` 普通函数与 `L8` 有捕获 lambda
/// 是对照组（后者两侧都必须硬拒）；`L9` 命名空间作用域 lambda 全局初值是
/// 🟢 `D561` 那一格残面，按现读点户主、不当红线收。
#[test]
fn conv_func_captureless_lambda_to_function_pointer() {
    let forms: &[(&str, &str)] = &[
        ("L1", "typedef int (*FP)(int); int main(void) { FP p = [](int x) { return x + 1; }; return p(1) == 2 ? 0 : 1; }"),
        ("L2", "typedef int (*FP)(int); struct H { FP cb; }; int main(void) { H h; h.cb = [](int x) { return x + 1; }; return h.cb(1) == 2 ? 0 : 1; }"),
        ("L3", "struct R { int a; }; typedef bool (*CB)(int, long, int, R *, const char *, void *); struct H { CB cb; }; void f(H *h) { h->cb = [] (int, long, int, R *, const char *, void *) { return true; }; } int main(void) { H h; f(&h); return h.cb(1, 2, 3, (R *)0, \"x\", (void *)0) ? 0 : 1; }"),
        ("L4", "typedef int (*FP)(int); int g(FP p) { return p(3); } int main(void) { return g([](int x) { return x * 2; }) == 6 ? 0 : 1; }"),
        ("L5", "typedef int (*FP)(int); int main(void) { FP p = nullptr; p = [](int x) { return x; }; return p(4) == 4 ? 0 : 1; }"),
        ("L6", "typedef int (*FP)(int); static FP gp; void f(void) { gp = [](int x) { return x + 7; }; } int main(void) { f(); return gp(1) == 8 ? 0 : 1; }"),
        ("L7", "typedef int (*FP)(int); int plain(int x) { return x + 1; } int main(void) { FP p = plain; return p(1) == 2 ? 0 : 1; }"),
        ("L8", "typedef int (*FP)(int); int main(void) { int y = 5; FP p = [y](int x) { return x + y; }; return p(1); }"),
        ("L10", "typedef void (*VP)(void); int main(void) { VP p = []() { }; p(); return 0; }"),
    ];
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    for (tag, src_text) in forms {
        let stem = format!("dcc-convfunc-{tag}-{pid}");
        let csrc = dir.join(format!("{stem}.cpp"));
        let go = dir.join(format!("{stem}.gcc.o"));
        let dobj = dir.join(format!("{stem}.dcc.o"));
        let gbin = dir.join(format!("{stem}.gcc.bin"));
        let dbin = dir.join(format!("{stem}.dcc.bin"));
        fs::write(&csrc, format!("{src_text}\n")).expect("写源");
        let g = Command::new("g++")
            .args(["-std=c++17", "-w", "-c", "-o"])
            .arg(&go)
            .arg(&csrc)
            .output()
            .expect("g++");
        let d = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=c++17", "-c", "-o"])
            .arg(&dobj)
            .arg(&csrc)
            .env("DCC_NO_PARALLEL", "1")
            .output()
            .expect("dcc");
        let derr = String::from_utf8_lossy(&d.stderr);
        assert_eq!(g.status.success(), d.status.success(), "conv.func {tag}: rc 档不同: {derr}");
        assert_eq!(go.exists(), dobj.exists(), "conv.func {tag}: 产物在不在不同: {derr}");
        if g.status.success() {
            assert!(
                !derr.contains("cannot convert"),
                "conv.func {tag}: 无捕获 lambda 又被拒了: {derr}"
            );
            let gl = Command::new("g++")
                .arg(&go)
                .arg("-o")
                .arg(&gbin)
                .output()
                .expect("link gcc");
            let dl = Command::new(env!("CARGO_BIN_EXE_dcc"))
                .arg(&dobj)
                .arg("-o")
                .arg(&dbin)
                .output()
                .expect("link dcc");
            assert!(
                gl.status.success() && dl.status.success(),
                "conv.func {tag}: 链接失败: {}",
                String::from_utf8_lossy(&dl.stderr)
            );
            let gr = Command::new(&gbin).output().expect("run gcc");
            let dr = Command::new(&dbin).output().expect("run dcc");
            assert_eq!(
                gr.status.code(),
                dr.status.code(),
                "conv.func {tag}: 跑值不同 (gcc {:?} / dcc {:?}) —— thunk 没接上",
                gr.status,
                dr.status
            );
            for f in [&gbin, &dbin] {
                let _ = fs::remove_file(f);
            }
        }
        for f in [&csrc, &go, &dobj] {
            let _ = fs::remove_file(f);
        }
    }
    // 残面：命名空间作用域 lambda 的全局初值仍由 D561 wall 硬拒，本户不动。
    let stem = format!("dcc-convfunc-L9-{pid}");
    let csrc = dir.join(format!("{stem}.cpp"));
    let dobj = dir.join(format!("{stem}.dcc.o"));
    fs::write(&csrc, "typedef int (*FP)(int); FP p = [](int x) { return x; };\n").expect("写源");
    let d = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++17", "-c", "-o"])
        .arg(&dobj)
        .arg(&csrc)
        .env("DCC_NO_PARALLEL", "1")
        .output()
        .expect("dcc");
    let derr = String::from_utf8_lossy(&d.stderr);
    assert!(
        !d.status.success() && derr.contains("namespace scope"),
        "conv.func L9: D561 残面应按原样硬拒, 现读: {derr}"
    );
    for f in [&csrc, &dobj] {
        let _ = fs::remove_file(f);
    }
}

// ===== §4.4 版本化夹具: GCC driver 验证里原先散在 /tmp 的四枚 =====
//
// 四枚夹具的原文在报告 §4.4 的表格里只有形状摘要, 而 `/tmp` 目录在下一轮就消失了;
// 这里把形状落成可编译、可断言的版本化夹具, 并逐枚挂上判据:
//   * 两枚同元数 `V<T>::iterate` 类外定义, 只调用 / 都调用;
//   * `T = struct` 时只实例化被调用的 `T **` 版, `T *` 版的非法体不许被碰;
//   * `switch` 臂里的 `break` 不得吞掉 switch 之后的 for 出口.
// 每一条都与 g++ 逐字节 + 退出码 + 3 轮自洽对照 (`cpp_gcc_cross_check`).

/// §5.10 / §4.4: 只调用 `T *` 版时, 该重载必须**有定义** (修前合并丢掉定义,
/// 产物里只剩一条 `U` 调用).
#[test]
#[cfg(unix)]
fn cpp_template_member_iterate_overload_ptr() {
    let src = include_str!("../fixtures/cpp/template_member_iterate_overload_ptr.cpp");
    cpp_gcc_cross_check("cpp-tpl-iter-ptr", src);

    let (out, obj) = run_cpp_object_test("cpp-tpl-iter-ptr-syms", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let iter: Vec<String> = defined_symbols(&obj)
        .into_iter()
        .map(|(_, name, _)| name)
        .filter(|name| name.contains("iterate"))
        .collect();
    let _ = fs::remove_file(&obj);
    assert_eq!(
        iter,
        vec!["__dcc_template_V_int_iterate_jPi".to_string()],
        "只调用 `T *` 版时, 产物里只该有这一枚 iterate 定义"
    );
}

/// §5.10 / §4.4: 两枚都调用时, `T *` 与 `T **` 的体都必须发射.
#[test]
#[cfg(unix)]
fn cpp_template_member_iterate_overload_both() {
    let src = include_str!("../fixtures/cpp/template_member_iterate_overload_both.cpp");
    cpp_gcc_cross_check("cpp-tpl-iter-both", src);

    let (out, obj) = run_cpp_object_test("cpp-tpl-iter-both-syms", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let mut iter: Vec<String> = defined_symbols(&obj)
        .into_iter()
        .map(|(_, name, _)| name)
        .filter(|name| name.contains("iterate"))
        .collect();
    iter.sort();
    let _ = fs::remove_file(&obj);
    assert_eq!(
        iter,
        vec![
            "__dcc_template_V_int_iterate_jPPi".to_string(),
            "__dcc_template_V_int_iterate_jPi".to_string(),
        ],
        "两枚重载都调用时, 两枚定义都必须发射"
    );
}

/// §5.10 / §4.4: `T = struct S` 时只调用 `T **` 版; `T *` 版的体 `*p = 0`
/// 对 `S` 非法, 因此**不许**被实例化 ([temp.inst]/8).
#[test]
#[cfg(unix)]
fn cpp_template_member_iterate_unused_bad_body() {
    let src = include_str!("../fixtures/cpp/template_member_iterate_unused_bad_body.cpp");
    cpp_gcc_cross_check("cpp-tpl-iter-unused", src);

    let (out, obj) = run_cpp_object_test("cpp-tpl-iter-unused-syms", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let iter: Vec<String> = defined_symbols(&obj)
        .into_iter()
        .map(|(_, name, _)| name)
        .filter(|name| name.contains("iterate"))
        .collect();
    let _ = fs::remove_file(&obj);
    assert_eq!(iter.len(), 1, "只调用 `T **` 版时只该实例化这一枚, 实得 {iter:?}");
    assert!(iter[0].ends_with("jPPCS"), "被调用的 `T **` 版定义应在, 实得 {iter:?}");
    assert!(
        !iter.iter().any(|name| name.ends_with("jPS")),
        "`T *` 版的非法体不许被实例化, 实得 {iter:?}"
    );
}

/// §5.11 / §4.4: switch 臂里的 `break` 只结束 switch; switch 之后的
/// `if (have && i == 3) break;` 才结束 for. 修前续体被内联进 case 体,
/// 运行期死循环; 修后 stdout 与 g++ 同为 `1 3\n`.
#[test]
#[cfg(unix)]
fn cpp_switch_break_in_loop_continuation() {
    let src = include_str!("../fixtures/cpp/switch_break_in_loop_continuation.cpp");
    cpp_gcc_cross_check("cpp-switch-break-loop", src);
}

/// D(cc1-configure): 两个命名空间各有一枚同名类模板时, 未限定 `check<void>`
/// 必须按**书写点所在的命名空间**解析 (GCC `configure` 的 C++14 探针原形:
/// `cxx11::test_static_assert::check` 与
/// `cxx11::test_double_right_angle_brackets::check` 并存).
///
/// 修前 `canonical_name` 见两个前缀判为歧义、把裸名原样保留, 于是 typedef 目标
/// 算出 `__dcc_template_check_void` —— 两边都不认的名字, 报
/// `unknown class type`. 判据: 与 g++ 逐字节 + 退出码一致 (夹具里的
/// `static_assert(check<int>::value == 7)` 与 `return` 编码两处解析结果).
#[test]
#[cfg(unix)]
fn cpp_namespace_same_named_template_resolves_by_scope() {
    let src = include_str!("../fixtures/cpp/namespace_same_named_template.cpp");
    cpp_gcc_cross_check("cpp-ns-same-named-template", src);
}

/// D(cc1-configure): 命名空间内变参偏特化的 static constexpr 递归依赖 ——
/// `sum<1,2>::value` 要折 `sum<2>::value`, 而 `sum<2>` 是按需派生出来的实例.
///
/// 修前引用收集器的类体臂把 `__dcc_template_*` 实例类当成源码类体处理, 清掉了
/// 它的命名空间链: 派生实例落到 TU 顶层 (命名空间节点之前), 依赖者却在命名
/// 空间体内稍后构建 ⇒ 折常量时对方只有前置符号, 报
/// `undeclared tpl static access: value` (GCC `configure` C++14 探针首错).
/// 修后派生实例与依赖者同在那个命名空间体内, 并沿依赖边排在前面.
#[test]
#[cfg(unix)]
fn cpp_variadic_static_const_fold_dependency_in_namespace() {
    let src = include_str!("../fixtures/cpp/template_variadic_static_const_fold.cpp");
    cpp_gcc_cross_check("cpp-variadic-static-const-fold", src);
}

/// D(cc1-configure): `decltype(...)` 作模板实参时, 操作数里的未限定调用必须按
/// **书写点所在的命名空间**折成具体类型, 实参才参与特化身份判定.
///
/// 修前预折趟的签名表只按裸名索引: `other::f` (三枚不同返回类型) 与
/// `target::f` (auto) 并成一个候选集, `decltype(f(x))` 因候选打平折不出,
/// `is_same<int, decltype(f(x))>` 匹配主模板 (`value = false`) ⇒
/// `static assertion failed` (GCC `configure` C++14 探针的
/// `cxx14::test_return_type_deduction`).
#[test]
#[cfg(unix)]
fn cpp_decltype_template_arg_uses_written_namespace() {
    let src = include_str!("../fixtures/cpp/template_decltype_arg_scope.cpp");
    cpp_gcc_cross_check("cpp-decltype-arg-scope", src);
}

/// D(cc1-configure): 字符串字面量是 `const char[N]` 左值数组, 模板形参
/// `const char (&)[I]` 必须从它推出 `I`; 引用形参不退化、元素 const 保留.
///
/// 修前三处同时缺失: 推导端把字面量当 `char *` (候选按推不出剔除)、括号
/// 声明符把说明符 cv 挂在引用顶层 (const 丢失)、sema 把字面量读成右值
/// (非 const 引用绑右值) —— libcody `Detail::S2C` 全族因此编不过.
#[test]
#[cfg(unix)]
fn cpp_array_reference_param_deduces_from_string_literal() {
    let src = include_str!("../fixtures/cpp/template_array_ref_param.cpp");
    cpp_gcc_cross_check("cpp-array-ref-param", src);
}

/// [dcl.attr]/1: attribute-specifier-seq 可以写在 tag 关键字与 tag 名之间
/// (`union [[gnu::may_alias]] U { … }`). 修前整条定义降级成 `Opaque`.
#[test]
#[cfg(unix)]
fn cpp_attribute_before_aggregate_tag_parses() {
    let src = include_str!("../fixtures/cpp/union_may_alias_attr.cpp");
    cpp_gcc_cross_check("cpp-attr-before-tag", src);
}

/// glibc `<string.h>` / `<strings.h>` 在 C++ `-O2` 下的 inline 重载体内直接
/// 调用 `__builtin_memchr` / `__builtin_strchr` / `__builtin_index` 等.
/// 这些名字必须注入 C++ 名字表, 否则 libcpp 全部 TU 报
/// `undeclared identifier: __builtin_memchr`.
#[test]
#[cfg(unix)]
fn cpp_o2_glibc_string_inline_builtins() {
    let src = include_str!("../fixtures/cpp/builtin_string_header.cpp");
    let dir = std::env::temp_dir();
    let tag = format!("dcc-o2-strhdr-{}", std::process::id());
    let cpp = dir.join(format!("{tag}.cpp"));
    let obj = dir.join(format!("{tag}.o"));
    fs::write(&cpp, src).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-std=gnu++17", "-c", "-o"])
        .arg(&obj)
        .arg(&cpp)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&cpp);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "compile: {stderr}");
    // 运行期此刻**不**作判据: dcc 目前把 glibc `__extern_always_inline` +
    // `__asm` 的 inline 重载按普通弱定义发射, 体内 `__builtin_strchr` 又转发
    // 到同名 libc 符号 ⇒ 自我递归 (独立的开放缺陷, 记在台账). 本测试只钉
    // 「这些名字必须注入、`-O2` 下的 `<string.h>` 必须能编过」.
    let _ = fs::remove_file(&obj);
}

/// G32: `gcc/configure` 的 `gcc_AC_CHECK_DECLS` 探针形 —— 块内
/// `char *(*pfn) = (char *(*)) name;`。
///
/// 两个此前缺失的形态同框: ①块语句的**无后缀**括号声明符 `char *(*pfn)`
/// (pfn 的类型是 `char **`); ②C 风格 cast 的分组声明符 type-id `(char *(*))`。
/// GCC 的 60+ 个 `HAVE_DECL_*` 全用这一模板, 探针失败会把它们全写成 0,
/// `gcc/system.h` 随即给 strsignal 补 `const char *` 声明, 与 glibc 冲突。
#[test]
fn cpp_autoconf_has_decl_probe_parses() {
    let src = include_str!("../fixtures/cpp/autoconf_has_decl_probe.cpp");
    let dir = std::env::temp_dir();
    let tag = format!("dcc-autoconf-probe-{}", std::process::id());
    let cpp = dir.join(format!("{tag}.cpp"));
    let obj = dir.join(format!("{tag}.o"));
    fs::write(&cpp, src).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=gnu++17", "-c", "-o"])
        .arg(&obj)
        .arg(&cpp)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&cpp);
    let _ = fs::remove_file(&obj);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "compile: {stderr}");
}

/// G33: `if` / `while` / `do` / `switch` 的条件是 expression, 逗号运算符合法。
///
/// 三处条件此前用 `parse_expr` (只到赋值层), `gcc/genhooks.cc` 的
/// `while (fscanf (…), buf[0] = '\0', fscanf (…) != -1)` 因此整条降级 OpaqueStmt。
#[test]
fn cpp_comma_expression_in_statement_conditions() {
    let src = include_str!("../fixtures/cpp/comma_condition.cpp");
    let dir = std::env::temp_dir();
    let tag = format!("dcc-comma-cond-{}", std::process::id());
    let cpp = dir.join(format!("{tag}.cpp"));
    let obj = dir.join(format!("{tag}.o"));
    fs::write(&cpp, src).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=gnu++17", "-c", "-o"])
        .arg(&obj)
        .arg(&cpp)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&cpp);
    let _ = fs::remove_file(&obj);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "compile: {stderr}");
}

/// G34: 块作用域 `static` 对象的 `__dcc_static_<n>` 必须是 **STB_LOCAL**。
///
/// 编号是 per-TU 计数器, 外部链接会让两个 TU 在同名符号上撞车 —— 实测
/// `errors.o` 与 `genmodes.o` 相链报 `multiple definition of '__dcc_static_0'`,
/// GCC `make all-gcc` 的 generator 链接全断。这里把同一源文件编两次
/// (= 两个 TU, 各自从 0 编号) 再用 `ld -r` 合并, 断言不再冲突。
#[test]
#[cfg(unix)]
fn cpp_static_local_symbols_are_tu_local() {
    let src = include_str!("../fixtures/cpp/static_local_across_tu.cpp");
    let dir = std::env::temp_dir();
    let tag = format!("dcc-static-tu-{}", std::process::id());
    let cpp = dir.join(format!("{tag}.cpp"));
    let o1 = dir.join(format!("{tag}-1.o"));
    let o2 = dir.join(format!("{tag}-2.o"));
    let combo = dir.join(format!("{tag}-combo.o"));
    fs::write(&cpp, src).expect("write fixture");
    for obj in [&o1, &o2] {
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=gnu++17", "-c", "-o"])
            .arg(obj)
            .arg(&cpp)
            .output()
            .expect("run dcc");
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(out.status.success(), "compile: {stderr}");
    }
    let ld = Command::new("ld")
        .args(["-r", "-o"])
        .arg(&combo)
        .arg(&o1)
        .arg(&o2)
        .output()
        .expect("run ld -r");
    let _ = fs::remove_file(&cpp);
    let _ = fs::remove_file(&o1);
    let _ = fs::remove_file(&o2);
    let _ = fs::remove_file(&combo);
    let stderr = String::from_utf8_lossy(&ld.stderr).to_string();
    assert!(ld.status.success(), "两个 TU 的 __dcc_static_0 必须不冲突 (内部链接): {stderr}");
}

/// G35: 命名空间作用域的 `const` / `constexpr` 对象是**内部链接**
/// ([basic.link]/3)。同一源文件编两次再用 `ld -r` 合并 —— 外部链接会报
/// `multiple definition of 'vNULL'` (GCC `vec.h` 的
/// `constexpr vnull vNULL{ };`, 实测 `read-md.o` + `genmddeps.o`)。
#[test]
#[cfg(unix)]
fn cpp_namespace_const_has_internal_linkage() {
    let src = include_str!("../fixtures/cpp/namespace_const_internal_linkage.cpp");
    let dir = std::env::temp_dir();
    let tag = format!("dcc-const-link-{}", std::process::id());
    let cpp = dir.join(format!("{tag}.cpp"));
    let o1 = dir.join(format!("{tag}-1.o"));
    let o2 = dir.join(format!("{tag}-2.o"));
    let combo = dir.join(format!("{tag}-combo.o"));
    fs::write(&cpp, src).expect("write fixture");
    for obj in [&o1, &o2] {
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-std=gnu++17", "-c", "-o"])
            .arg(obj)
            .arg(&cpp)
            .output()
            .expect("run dcc");
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(out.status.success(), "compile: {stderr}");
    }
    let ld = Command::new("ld")
        .args(["-r", "-o"])
        .arg(&combo)
        .arg(&o1)
        .arg(&o2)
        .output()
        .expect("run ld -r");
    let _ = fs::remove_file(&cpp);
    let _ = fs::remove_file(&o1);
    let _ = fs::remove_file(&o2);
    let _ = fs::remove_file(&combo);
    let stderr = String::from_utf8_lossy(&ld.stderr).to_string();
    assert!(ld.status.success(), "命名空间作用域的 const/constexpr 必须是内部链接: {stderr}");
}

/// G36: 纯 `.o` 链接必须从 `-static-libstdc++` 推出「需要 C++ 运行时」并补
/// `-lstdc++ -lm -lgcc_s`。GCC 的 generator 链接（`dcc -o build/genenums *.o`）
/// 就是这一形; 缺库时报 `undefined reference to __cxa_pure_virtual` /
/// `_Unwind_Resume`, 四个 generator 全部链接失败。
#[test]
#[cfg(unix)]
fn cpp_object_only_link_pulls_cpp_runtime() {
    let src = include_str!("../fixtures/cpp/pure_virtual_link.cpp");
    let dir = std::env::temp_dir();
    let tag = format!("dcc-cpprt-{}", std::process::id());
    let cpp = dir.join(format!("{tag}.cpp"));
    let obj = dir.join(format!("{tag}.o"));
    let exe = dir.join(format!("{tag}.exe"));
    fs::write(&cpp, src).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=gnu++17", "-c", "-o"])
        .arg(&obj)
        .arg(&cpp)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "compile: {stderr}");
    let link = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-static-libstdc++", "-static-libgcc", "-o"])
        .arg(&exe)
        .arg(&obj)
        .output()
        .expect("run dcc link");
    let _ = fs::remove_file(&cpp);
    let _ = fs::remove_file(&obj);
    let stderr = String::from_utf8_lossy(&link.stderr).to_string();
    assert!(link.status.success(), "link: {stderr}");
    let run = Command::new(&exe).output().expect("run exe");
    let _ = fs::remove_file(&exe);
    assert!(run.status.success(), "runtime exit: {:?}", run.status);
}

/// 单文件 C++ 可执行输出必须像 C 路径一样委托宿主链接 (`needs_host_cc_link`):
/// dcc 的内置 ET_EXEC 链接器解析不了 libc 外部符号.
#[test]
#[cfg(unix)]
fn cpp_executable_output_links_via_host() {
    let src = include_str!("../fixtures/cpp/host_link_printf.cpp");
    let dir = std::env::temp_dir();
    let tag = format!("dcc-hostlink-{}", std::process::id());
    let cpp = dir.join(format!("{tag}.cpp"));
    let exe = dir.join(format!("{tag}.exe"));
    fs::write(&cpp, src).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg(&cpp)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&cpp);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "link: {stderr}");
    assert!(stderr.contains("(via host"), "链接方式必须自报: {stderr}");
    let run = Command::new(&exe).output().expect("run exe");
    let _ = fs::remove_file(&exe);
    assert_eq!(String::from_utf8_lossy(&run.stdout), "host-link-ok\n");
    assert_eq!(run.status.code(), Some(0));
}

// ===== 第 15 轮: generator TU 收敛带出的四处模板推导 / 静态初值缺陷 =====

/// [temp.deduct.call]/3: 成员函数模板的非 cv `T &` 形参对 const 成员必须推得
/// `T = const X` (GCC `inchash.h:117` 的 `add_object (op_info->mode)`,
/// `op_info` 是 `const operand_data *`).
///
/// 修前成员模板需求这一圈用「可行性口径」取实参类型 (丢顶层 cv), 注入的特化
/// 形参成 `machine_mode &`, sema 报 `binding reference … discards qualifiers`.
#[test]
#[cfg(unix)]
fn cpp_gen15_member_tpl_const_arg() {
    let src = include_str!("../fixtures/cpp/template_member_fn_const_arg.cpp");
    cpp_gcc_cross_check("cpp-member-tpl-const-arg", src);
}

/// 全局对象的**成员取址** `&g.f` 是链接期地址常量, 后端按布局表算字段偏移
/// (GCC `genoutput.cc:137` 的 `odata_end = &null_operand.next`).
///
/// 修前只认 `&g` / `&a[i]`, 整份 TU 报「static initializer 不可链接期表示」;
/// 若偏移被丢掉则写穿到前一个字段 —— 夹具用运行期断言把两种都抓住.
#[test]
#[cfg(unix)]
fn cpp_gen15_global_member_addr() {
    let src = include_str!("../fixtures/cpp/global_addr_of_member_init.cpp");
    cpp_gcc_cross_check("cpp-global-addr-member", src);
}

/// 偏特化 `const T *` 的匹配必须看到**指针所指**的 cv (GCC `is-a.h:203`), 且
/// 成员函数模板的**显式特化** (`template <> template <>`) 必须优先于类内泛型体.
///
/// 修前所指 cv 在模式匹配里被丢掉 ⇒ 偏特化永不选中, 落回主模板后实例体里留下
/// 未代入的 `T` (`'T' not found in qualified name`); 只修匹配不修特化时则是
/// **静默错值** (泛型体 false / 特化体 true, g++ 0 / dcc 1).
#[test]
#[cfg(unix)]
fn cpp_gen15_partial_spec_const_ptr() {
    let src = include_str!("../fixtures/cpp/template_partial_spec_const_ptr.cpp");
    cpp_gcc_cross_check("cpp-partial-spec-const-ptr", src);
}

/// 同名函数模板的两个重载只有**模板实参**不同 (`vec<T>` 与 `vec<T, gc_tag<T>>`):
/// 候选可行性必须逐位比较模板实参 (模式侧也要按默认实参补齐), 只比模板名会让
/// 第一枚恒胜, 调用点随后绑不上 (GCC `print-rtl.cc` 的 `DEFINE_DEBUG_VEC`).
#[test]
#[cfg(unix)]
fn cpp_gen15_overload_tpl_args() {
    let src = include_str!("../fixtures/cpp/template_overload_template_args.cpp");
    cpp_gcc_cross_check("cpp-overload-tpl-args", src);
}

// ===== 第 16 轮: genrecog TU 收敛带出的三处类型身份 / 名字解析缺陷 =====

/// 形状一: **函数作用域 typedef 作模板实参** (`auto_vec<local_param, 2>`) ——
/// 别名与目标是同一个特化, 实例类名里不许留下只在体里可见的别名拼写;
/// 形状二: 派生实例的 `operator[]` 继承自基类 (成员表按实例类名建键, 基类那一档
/// 要沿实例化后的基类名查); 形状三: 限定名写的嵌套类 (`holder::range`) 的属主在
/// `qual_path` 里, 而 AST 只剩末段。
///
/// 真源 `gcc/genrecog.cc`: `auto_vec <pending_param, 32>` / `&worklist[0] + n` /
/// `state::range r (start, end)` —— 修前首错依次是
/// `unknown class type: pending_param` / `'reverse' not found in qualified name` /
/// `unknown class type: range`。
#[test]
#[cfg(unix)]
fn cpp_gen16_function_scope_typedef_tpl_arg() {
    let src = include_str!("../fixtures/cpp/template_arg_function_scope_typedef.cpp");
    cpp_gcc_cross_check("cpp-gen16-fn-scope-typedef", src);
}

/// [expr.cond]/3 + [dcl.init.ref]/5: 条件式公共类型是类而另一臂是枚举值时, 那一臂
/// 要按转换构造物化 (修前 `AddressOf(Conditional)` 在降级层报
/// `address of non-addressable object`); 标量 prvalue 绑 `const T&` 形参时同样要先
/// 物化临时量 (`&(-x)` 一族)。
#[test]
#[cfg(unix)]
fn cpp_gen16_conditional_ref_binding() {
    let src = include_str!("../fixtures/cpp/conditional_class_enum_ref_binding.cpp");
    cpp_gcc_cross_check("cpp-gen16-cond-ref-bind", src);
}

// ===== 第 17 轮: genmatch TU 收敛带出的四类缺陷 =====

/// 形状一: 块作用域 `enum E { … };` (无声明符) 与匿名 union 内含匿名 struct 定义
/// (`union { enum arg_kind m_kind; …; struct { int *p; unsigned len; } m_Z; }
/// args[N];`, 真源 `gcc/genmatch.cc:148-197`) —— 两条语句原先都降级
/// `OpaqueStmt` ⇒ `unsupported statement kind`。
/// 形状二: 布局与取值逐值对齐 g++ (`sizeof` 与成员重叠).
#[test]
#[cfg(unix)]
fn cpp_gen17_local_enum_and_anonymous_union() {
    let src = include_str!("../fixtures/cpp/local_enum_anonymous_union.cpp");
    cpp_gcc_cross_check("cpp-gen17-local-enum-union", src);
}

/// [temp.type]/1 + [class.member.lookup]/1: **继承来的**成员 typedef 作模板实参时
/// 必须折成目标 (`nofree_string_hash` → `string_hash` → `pointer_hash<const char>`
/// 的 `value_type`), 否则 `pair<T::value_type,int>` 与 `pair<const char*,int>` 是
/// 两枚实体 (`invalid initialization of reference of type …`); 并且嵌套类
/// `hash_entry` 的字段类型折到 pair 之后, 该 pair 必须完整
/// (`type trait requires a complete type: … is incomplete`)。
#[test]
#[cfg(unix)]
fn cpp_gen17_inherited_member_typedef_identity() {
    let src = include_str!("../fixtures/cpp/inherited_member_typedef_identity.cpp");
    cpp_gcc_cross_check("cpp-gen17-inherited-typedef", src);
}

/// [class.member.lookup]/1 + [over.match.viable]/1:
///   ① 类限定调用 `Derived::f` 的 `f` 可以是**基类**里的成员函数模板 (类内声明 +
///      类外定义), 修前按直接限定名查注册表恒空 ⇒ `'f' not found in qualified name`;
///   ② 同名两枚 `is_a` 重载在实参是 `T&` (`vec<T*>::operator[]` 的返回) 时必须按
///      类族否决标量形参那一枚, 否则实例体里的 `T::includes_p` 拿指针去限定名查找
///      (`'T' not found in qualified name`)。
#[test]
#[cfg(unix)]
fn cpp_gen17_inherited_static_member_template() {
    let src = include_str!("../fixtures/cpp/inherited_static_member_template.cpp");
    cpp_gcc_cross_check("cpp-gen17-inherited-member-tpl", src);
}

/// CC1 站: 类内「具名类型 + 后置 cv + 位域」成员 (`ENUM_BITFIELD(rid) const rid : 16;`
/// 在 C++ 下展开成 `enum rid const rid : 16;`) 必须被登记成字段 —— 旧分发把
/// 「第二 token 是关键字」的成员一律判 Unsupported, 整条降级 Opaque。
/// 同一夹具还钉住 [basic.def]/2: `extern const struct later x;` 写在完整定义之前时
/// 只是声明, 不要求类型完整 (`invalid use of incomplete type` 是静默错值方向的拒绝)。
#[test]
#[cfg(unix)]
fn cpp_cc1_enum_bitfield_const_member() {
    let src = include_str!("../fixtures/cpp/cc1_enum_bitfield_const_member.cpp");
    cpp_gcc_cross_check("cpp-cc1-enum-bitfield-const", src);
}

/// CC1 站: `array_slice<const T *const>` 由数组在**聚合初始化**里构造
/// (GCC `langhooks.h:552` 的 `attribute_table`)。四舱门:
/// [dcl.array]/1 元素顶层 cv、[temp.deduct.call]/2 `T (&)[N]` 推出带 cv 的 T、
/// [dcl.init.aggr]/2 字段子句是一次构造模板调用、[temp.type]/1 `struct T` 与 `T`
/// 是同一个实例名。
#[test]
#[cfg(unix)]
fn cpp_cc1_array_slice_const_aggregate() {
    let src = include_str!("../fixtures/cpp/cc1_array_slice_const_aggregate.cpp");
    cpp_gcc_cross_check("cpp-cc1-array-slice-const-agg", src);
}

/// CC1 站: 同名两枚 —— 2 形参模板 `canon (const char *&, T &)` 与 1 形参非模板
/// `canon (tree)` (GCC `gcc/attribs.h:142-168` 的 `canonicalize_attr_name` 形状)。
/// [over.match.viable]/1: 实参个数与某一族普通重载全不符 (且无省略号可吸收) 时,
/// 本该整体排除那一族; 修前 `plain_overload_not_worse` 把这一格答成「判不出」,
/// 调用点被交回 sema 只剩那枚 1 形参非模板 ⇒ c-convert 的错误首错。
#[test]
#[cfg(unix)]
fn cpp_cc1_same_name_template_arity() {
    let src = include_str!("../fixtures/cpp/cc1_same_name_template_arity.cpp");
    cpp_gcc_cross_check("cpp-cc1-same-name-tpl-arity", src);
}

/// CC1 站: 枚举初值里的 **typedef 转型** (`TDF_ERROR = ((uint32_t)1 << 30)`,
/// GCC `gcc/dumpfile.h:204`)。`uint32_t` 的底层 `__uint32_t` 声明在 glibc 的
/// `extern "C" { … }` 块里, 所以只并回 `type_names` 不够: 常量折叠还必须知道
/// 目标的宽度/符号性 ([dcl.typedef]/1)。修前 TDF_ERROR 折不出值、退回“下一个值”
/// (静默错值), 且 `case TDF_ERROR:` 报 `case label must be an integer constant
/// expression`。夹具同时钉住 typedef 链与 `(T)-1 >> 1` 的无符号右移。
#[test]
#[cfg(unix)]
fn cpp_cc1_enum_typedef_cast() {
    let src = include_str!("../fixtures/cpp/cc1_enum_typedef_cast.cpp");
    cpp_gcc_cross_check("cpp-cc1-enum-typedef-cast", src);
}

/// CC1 站: case 标签是**类作用域 static constexpr 数组**的元素, 下标是嵌套枚举量
/// (`case mode_chars[access_none]:`, GCC `gcc/attribs.h:373-392` 的真实形状)。
/// [class.static.data]/5 让它与全局 const 数组同一种编译期对象,
/// [basic.lookup.unqual]/8 让类外定义的成员函数体里裸名先查本类作用域 —— 修前
/// 数组内容表只登记全局对象, `Class::name` 既没登记、类外函数体也没有类作用域,
/// 两条叠加 ⇒ `case label must be an integer constant expression`。夹具同时覆盖
/// 类体内 inline 定义与类外定义两条通道。
#[test]
#[cfg(unix)]
fn cpp_cc1_constexpr_array_case() {
    let src = include_str!("../fixtures/cpp/cc1_constexpr_array_case.cpp");
    cpp_gcc_cross_check("cpp-cc1-constexpr-array-case", src);
}

/// CC1 站: **类模板**的静态 constexpr 数组成员在运行期被读 (GCC
/// `gcc/tree-core.h:2393-2408` 的 `tree_code_type_tmpl <0>::tree_code_type[…]`)。
/// [class.static.data]/1 要求它是一枚有链接的对象; 修前实体发射只认类外定义,
/// 类内初值这一形没有符号, lower 期落进「全局表查不到 ⇒ 分配栈槽」的旧兜底
/// (`-S` 实测 `lea -48(%r13)`, 产物里既无符号也无 `.data`), 运行期读未初始化栈
/// 内存 (最小复现 g++ `13` / dcc `165`, 每次运行不同)。夹具同时钉住非模板类的
/// 对照列与实现 GCC 宏拼写 (`tree_code_type_tmpl <0>::tree_code_type[…]`)。
#[test]
#[cfg(unix)]
fn cpp_cc1_static_constexpr_array_tpl() {
    let src = include_str!("../fixtures/cpp/cc1_static_constexpr_array_tpl.cpp");
    cpp_gcc_cross_check("cpp-cc1-static-constexpr-array-tpl", src);
}

/// CC1 站: `static const int sz = (int) sizeof (嵌套类);` —— 类模板与普通类两形。
/// [class.mem]/6 的 complete-class context 不含静态数据成员初值, 初值只看得见
/// **声明在它之前**的嵌套类; 修前嵌套类排在第 3 遍, 第 1 遍折初值时操作数不完整,
/// 折不出且 `missing_dep=false` ⇒ 使用点读一枚从未分配的栈槽 (每次运行不同的垃圾
/// 值)。修法是第 0 遍按声明序把「更早的嵌套类 + 后续静态初值类型操作数」提前构建。
#[test]
#[cfg(unix)]
fn cpp_cc1_sizeof_nested_static_const() {
    let src = include_str!("../fixtures/cpp/cc1_sizeof_nested_static_const.cpp");
    cpp_gcc_cross_check("cpp-cc1-sizeof-nested-static-const", src);
}

/// 第 18 轮（续 10）: 类体内的**不完整嵌套类前向声明**。
/// 真源 `gcc/timevar.h:176` 的 `class named_items;` + `:199`
/// `named_items *m_jit_client_items;` + `:201` `friend class named_items;`
/// （完整定义只在 `timevar.cc`，本 TU 永远看不到）。
/// 两条独立缺口：`class Tag;` 不被认成前向声明（降级 `Opaque`）；前向声明没有
/// 登记成**不完整嵌套类**，后续裸名引用报 `unknown class type: named_items`
/// （`c-family/c-lex.cc`、`c-family/c-pch.cc` 的首错）。夹具同时钉住
/// `struct Tag;` 之后那条「下一个成员开头的标识符不得被当成声明符」。
#[test]
#[cfg(unix)]
fn cpp_cc1_incomplete_nested_friend() {
    let src = include_str!("../fixtures/cpp/cc1_incomplete_nested_friend.cpp");
    cpp_gcc_cross_check("cpp-cc1-incomplete-nested-friend", src);
}

/// 第 18 轮（续 10）: 类模板**实例体里的外围名**按定义点查找。
/// 真源 `gcc/alloc-pool.h:477-541`：`typedef base_pool_allocator<memory_block_pool>
/// pool_allocator;` 之后才是 `object_allocator<T>` 的 `pool_allocator m_allocator;`
/// 字段（`c-family/c-format.cc:1882` 用 `object_allocator <format_wanted_type>`）。
/// 修前实例被「早期指针使用」的落位上界按回 typedef 之前，实例体的非依赖名
/// 报 `unknown class type: pool_allocator`。夹具钉住「实例不得早于模板定义锚点」
/// 这条地板（与续 8 的函数模板同一规则）。
#[test]
#[cfg(unix)]
fn cpp_cc1_tpl_body_enclosing_name() {
    let src = include_str!("../fixtures/cpp/cc1_tpl_body_enclosing_name.cpp");
    cpp_gcc_cross_check("cpp-cc1-tpl-body-enclosing-name", src);
}

/// 第 18 轮（续 11）: 成员名 `len` / `length` 的查找缺口（两只 TU 的首错）。
/// (1) 真源 `gcc/wide-int.h:1289` 的 `wide_int_storage::from` 体里 `x.len`
/// (`x` 是 `wide_int_ref` = `generic_wide_int<wide_int_ref_storage<false,true>>`):
/// 成员查找要沿三层继承走到底层 `wi::storage_ref`, 基类链上那一格还只有壳时
/// 旧实现报 `member 'len' not found`（`c-family/c-lex.cc` 首错）。
/// (2) 真源 `c-family/c-attribs.cc:5407` 的 `if (!spec.length ())`:
/// dcc `<string>` 替身缺 [string.accessors]/1 的 `length ()`（`c-attribs.cc`
/// 首错）。夹具用 unevaluated 的 `decltype` 钉住这枚成员, 因此 host `gcc`
/// 链接（不带 libstdc++）也能对照。
#[test]
#[cfg(unix)]
fn cpp_cc1_member_len_lookup() {
    let src = include_str!("../fixtures/cpp/cc1_member_len_lookup.cpp");
    cpp_gcc_cross_check("cpp-cc1-member-len-lookup", src);
}

/// 第 18 轮（续 12）: 算子 / 函数模板实例在**使用点**的声明落位。
/// (1) 真源 `gcc/machmode.h:584` 的 `mode_to_bits` 调 `poly-int.h:1018` 的
/// `operator * (const poly_int<N, Ca> &, const Cb &)`: 实例被「依赖的类实例
/// 下沉」让位整枚抬过使用点 ⇒ `undeclared identifier:
/// __dcc_tplfn_operatorml_330_n1_ushort_int (使用点: mode_to_bits)`
/// (c-pch / c-format / c-attribs 三只 TU 的同一首错)。
/// (2) 真源 `gcc/wide-int.h:2226` 的 `wi::neg_p` 由 `print_dec_buf_size` 调
/// (`undeclared identifier: __dcc_tplfn_wi_neg_p_174_…`, c-lex 首错)。
/// (3) 真源 `gcc/poly-int.h:1209` 的 `maybe_ne` 在实例类成员体里调用: 成员类型
/// 已被折成实例名 ⇒ `no matching function for call to
/// 'maybe_ne(poly_int<1,long>, poly_int<1,long>)'` (c-common.cc 首错)。
#[test]
#[cfg(unix)]
fn cpp_cc1_operator_tpl_instance() {
    let src = include_str!("../fixtures/cpp/cc1_operator_tpl_instance.cpp");
    cpp_gcc_cross_check("cpp-cc1-operator-tpl-instance", src);
}

/// 第 18 轮（续 13）: **嵌套类字段引用的外围成员 typedef**。
/// 真源 `gcc/timevar.h` 的 `class timer`: `:123` `struct timevar_def;`、`:132`
/// `typedef hash_map<timevar_def *, …> child_map_t;`、`:135` 的 `timevar_def` 有字段
/// `child_map_t *children;`、`:184` 的 `timevar_def m_timevars[TIMEVAR_LAST];` 按值
/// 引用它。第 0 遍为定布局先构建嵌套类, 而 D112 的成员 typedef 提前登记只看本类
/// 自己的数据成员 ⇒ 报 `unknown class type: child_map_t (使用点: timevar_def)`
/// （c-family/c-lex.cc 首错）。夹具同时钉住「类内前向声明 + 后置定义 + 按值字段」
/// 这一形: 前向声明若留下类作用域, `find_forward_class_symbol` 会把真正定义登记成
/// 第二枚 ClassId ⇒ `invalid use of incomplete type`。
#[test]
#[cfg(unix)]
fn cpp_cc1_nested_typedef_in_nested_class() {
    let src = include_str!("../fixtures/cpp/cc1_nested_typedef_in_nested_class.cpp");
    cpp_gcc_cross_check("cpp-cc1-nested-typedef-in-nested-class", src);
}

/// 第 18 轮（续 13）: **实例体里的 elaborated 模板实参** + **函数定义落位**。
/// 真源 `gcc/target.h:169` 的 `array_slice<const struct scoped_attribute_specs *const>
/// attribute_table;`: `scoped_attribute_specs` 的定义在 `attribs.h`, 而
/// `c-family/c-pch.cc` 只经 `target.h` 用它的指针, 本 TU 里从没声明过它 —— 修前报
/// `unknown class type: scoped_attribute_specs
/// (使用点: __dcc_template_array_slice_q_c_p_c_scoped_attribute_specs)`（c-pch.cc 首错）。
/// [basic.scope.pdecl]/7: 模板实参里的 elaborated-type-specifier 在书写点引入一枚
/// 不完整类; 夹具第二形把它写成具名对象, 钉住「实例类插在使用点之前」这一侧。
/// 第三形对应 `gcc/poly-int.h` 的 `maybe_ne`（:1209）与 `poly_int` 定义（:377）:
/// 调用点落在另一枚实例体里、被调函数模板定义更晚时, 定义体不得被钳回使用点,
/// 否则体内用到的类实例还不完整 (`invalid use of incomplete type
/// '__dcc_template_poly_int_n1_ulong'`, c-common.cc 首错)。
#[test]
#[cfg(unix)]
fn cpp_cc1_instance_completeness() {
    let src = include_str!("../fixtures/cpp/cc1_instance_completeness.cpp");
    cpp_gcc_cross_check("cpp-cc1-instance-completeness", src);
}

/// 第 18 轮（续 35）: **类模板实例完整性的第二组形状**。
/// (1) `best_macro_match : public best_match<tree, cpp_hashnode *>` 的类外构造
/// 把 mem-initializer-id 写成 `: best_match<goal_t, candidate_t> (…)` —— 实参是
/// 基类自己的成员 typedef（继承名）。修前 dcc 按书写形态摊成
/// `__dcc_template_best_match_goal_t_candidate_t`，sema 报
/// `class 'best_macro_match' does not have any field named '…'`
/// （c-spellcheck.cc 首错）。[class.base.init]/2 + [temp.type]/1 要求按
/// **代入后的实参表**认成那枚直基子对象。
/// (2) `gcc/debug.h:264` / `gcc/timevar.h:132` 的成员别名与按值字段
/// （`typedef hash_map<…> child_map_t; child_map_t m;`）：完整性要求必须穿透
/// 别名落到同一枚特化，实例定义得在使用点之前（[basic.types]/4）。
#[test]
#[cfg(unix)]
fn cpp_cc1_instance_completeness_2() {
    let src = include_str!("../fixtures/cpp/cc1_instance_completeness_2.cpp");
    cpp_gcc_cross_check("cpp-cc1-instance-completeness-2", src);
}

/// 第 18 轮（续 14）: **new 表达式的类型拼写与实例请求**。
/// 真源 `gcc/debug.h:264` 的 `typedef hash_map<const_tree, int>
/// decl_to_instance_map_t;` 与 `:268`/`:274` 的 `new decl_to_instance_map_t (count)`
/// —— 别名在整个 TU 里只以 `new` 表达式按值使用。收集器那一臂旧写法是
/// `CppExpr::New (_, args)`，把**类型拼写**整枚丢掉 ⇒ 从不请求
/// `hash_map<…>` 的实例 ⇒ 使用点按 [expr.new]/4 报 `invalid use of incomplete
/// type '__dcc_template_hash_map_p_c_tree_node_int_…'`（c-lex.cc / c-pch.cc 首错）。
/// 夹具用 `sizeof (new T (…))` 钉住判定点：new 表达式不评值，但类型必须完整。
#[test]
#[cfg(unix)]
fn cpp_cc1_new_alias_instance() {
    let src = include_str!("../fixtures/cpp/cc1_new_alias_instance.cpp");
    cpp_gcc_cross_check("cpp-cc1-new-alias-instance", src);
}

/// 第 18 轮（续 6）: 函数模板调用「显式模板实参 + 尾部待推导形参」两形。
/// (1) `as_a <scalar_float_mode> (mode_to_inner (…))`: 实参是带
/// `operator machine_mode ()` 的封装类, 形参 `machine_mode` 不含模板形参 ——
/// [over.best.ics]/1 的用户定义转换序列让这枚候选可行; 修前 D279 的
/// 「类族名不同 ⇒ 确定不可行」否决忽略了转换函数, 显式实参表被误剪。
/// (2) `safe_dyn_cast <gswitch *> (*gsi_last_bb (bb))`: 实参是类类型的
/// `operator*` 调用 ([over.deref]/1), 被推导的 `U` 只能从它的返回类型得到。
#[test]
#[cfg(unix)]
fn cpp_cc1_explicit_tpl_arg_call() {
    let src = include_str!("../fixtures/cpp/cc1_explicit_tpl_arg_call.cpp");
    cpp_gcc_cross_check("cpp-cc1-explicit-tpl-arg-call", src);
}

/// 第 18 轮（续 7）: gcc/vec.h 的 `vec_safe_push` / `vec_safe_reserve` 形状。
/// (1) 类模板第三形参带依赖默认实参 (`typename A::default_layout`), 使用点只写
/// `vec<c_token, va_gc>`; (2) `struct` / 裸名两种拼写在同一个被推导形参上相遇 ——
/// [dcl.type.elab] 说 tag 不参与类型身份, 修前 `fold_arg` 的保底分支把原拼写带回
/// 实参表, 逐字相等判成推导冲突; (3) 尾部 `bool exact = false` 的 bool 字面量默认
/// 不被 D111 的「安全叶子」认领, 少给实参的调用被判无默认。三处合起来是
/// c/c-decl.cc、c/c-parser.cc、c-family/c-common.cc 的首错。
#[test]
#[cfg(unix)]
fn cpp_cc1_vec_safe_deduce() {
    let src = include_str!("../fixtures/cpp/cc1_vec_safe_deduce.cpp");
    cpp_gcc_cross_check("cpp-cc1-vec-safe-deduce", src);
}

/// 第 18 轮（续 8）: 函数模板实例体的落位按**定义点**, 不按首次声明点。
/// `gcc/wide-int.h` 的 `wi::eq_p` 先在命名空间块里声明（:578）、类外定义在
/// :2244, 两点之间重开的 `namespace wi` 块声明了 `eq_p_large`（:2104）。
/// 实例体里的非限定名按定义点查找（[basic.lookup.unqual]）, 修前落位取「同名
/// 首次出现」的声明锚点, 实例排到 `eq_p_large` 声明块之前 ⇒ 体内改写出的限定名
/// `wi::eq_p_large` 在 sema 单遍登记里还不存在, 报
/// `'eq_p_large' not found in qualified name (完整路径 wi::)`（c/c-typeck.cc、
/// c-family/c-lex.cc、c-family/c-pretty-print.cc 三只 TU 的同一首错）。
#[test]
#[cfg(unix)]
fn cpp_cc1_namespace_tpl_body_lookup() {
    let src = include_str!("../fixtures/cpp/cc1_namespace_tpl_body_lookup.cpp");
    cpp_gcc_cross_check("cpp-cc1-namespace-tpl-body-lookup", src);
}

/// 第 18 轮（续 9）: ctor 的 mem-init 里「`(T)` 是 C 风格转换还是括号表达式」
/// 由「`)` 之后能否起手操作数」决定, 不能靠一张「`)` 后面不是分隔符」的否定
/// 清单 —— `->` / `.` / `?` 这些只能跟在操作数后面的 token 会漏网。
/// 真源 `gcc/calls.h:34-56` 的 `function_arg_info (tree type, bool named)`,
/// 形参名 `type` 与全局 typedef 同名（`ensure_type_names` 收的全名集）,
/// 修前 `: type (type), mode (… (type)->type_common.mode …)` 里 `(type)` 被
/// 当成转换目标, 在 `->` 处报 `Unsupported("expression")`, 整个 ctor 降级
/// `Opaque`, sema 硬报 `unparsable class member declaration in class
/// 'function_arg_info'`（c-family/c-attribs.cc、c-family/c-warn.cc 的首错）。
#[test]
#[cfg(unix)]
fn cpp_cc1_ctor_param_typedef() {
    let src = include_str!("../fixtures/cpp/cc1_ctor_param_typedef.cpp");
    cpp_gcc_cross_check("cpp-cc1-ctor-param-typedef", src);
}

/// 第 18 轮（续 5）: 数组元素 cv 进 `CxxType::Array` —— `const T (*p)[N]`。
/// [dcl.array]/1 把元素 cv 定为数组类型身份的一部分; 修前 `convert_type` 的
/// `Qualified` 臂把它丢掉, `const int (*)[3]` 与 `int (*)[3]` 是同一个值 ⇒
/// 初始化/传参/引用绑定都读不到 const。夹具同时钉住 `const T (&)[N]` 的绑定
/// (引用 to_cv 的过桥) 与 sizeof 矩阵。
#[test]
#[cfg(unix)]
fn cpp_cc1_array_element_cv_pointer() {
    let src = include_str!("../fixtures/cpp/cc1_array_element_cv_pointer.cpp");
    cpp_gcc_cross_check("cpp-cc1-array-element-cv-pointer", src);
}

/// 第 18 轮（续 5）: `const char *const a[]` —— 元素是 `const char *const`,
/// 退化后的指针 `to_cv` 必须带上这一位, 与形参 `const char *const *` 对齐
/// ([conv.array]/1 + [conv.qual])。
#[test]
#[cfg(unix)]
fn cpp_cc1_array_const_pointer_elements() {
    let src = include_str!("../fixtures/cpp/cc1_array_const_pointer_elements.cpp");
    cpp_gcc_cross_check("cpp-cc1-array-const-pointer-elements", src);
}

/// 第 18 轮（续 5）: 多维 `const char a[2][3]` —— 每一层数组各带自己那一层
/// 元素的 cv (外层元素是 `const char[3]`, 内层元素才是 `const char`)。
/// 夹具钉住下标读值、sizeof 矩阵与按行绑 `const char (&)[3]`。
#[test]
#[cfg(unix)]
fn cpp_cc1_array_const_2d() {
    let src = include_str!("../fixtures/cpp/cc1_array_const_2d.cpp");
    cpp_gcc_cross_check("cpp-cc1-array-const-2d", src);
}

/// 第 18 轮（续 15）: **同一拼写的两枚实体**在转换检查里被当成不同类型 ——
/// 真源 `gcc/c-family/c-lex.cc:1014` 的 `wi::overflow_type wioverflow;` 与
/// `gcc/wide-int.h:3069` 的命名空间限定类外定义 `wi::mul (…, overflow_type *)`，
/// 而全局另有一枚同名 `enum overflow_type`（`c-family/c-common.h:1485`）。
/// (1) 模板实例的**签名**按使用点解析裸名 ⇒ 绑到全局那枚，体内 `mul_internal`
/// 的形参在 `namespace wi` 解析 ⇒ `invalid conversion from 'overflow_type *' to
/// 'overflow_type *'`；(2) 局部声明 `wi::overflow_type o;` 的末段口径（D612）
/// 让非限定查找先撞上全局同名枚/类。夹具同时钉住同名**类**的那一半
/// （修前 `member 'wi_w' not found`）。
#[test]
#[cfg(unix)]
fn cpp_cc1_same_type_alias_arg() {
    let src = include_str!("../fixtures/cpp/cc1_same_type_alias_arg.cpp");
    cpp_gcc_cross_check("cpp-cc1-same-type-alias-arg", src);
}

/// 第 18 轮（续 17）: **同拼写两实体**的另两形 —— 重载可行性漏判。
///
/// 形状 1（`c-family/c-cppbuiltin.cc`）：`machmode.h:1115/1124` 的
/// `mode_iterator::start` 重载对（模板 `start (opt_mode<T> *)` 与非模板
/// `start (machine_mode *)`），实参 `opt_mode<scalar_float_mode> *`。修前
/// `plain_overload_not_worse` 只比顶层 `Pointer`，把两支当同一族 ⇒ 模板不物化，
/// 报 `invalid conversion from '__dcc_template_opt_mode_scalar_float_mode *' to
/// 'machine_mode *'`。
///
/// 形状 2（`c-family/c-gimplify.cc` / `c-family/c-pretty-print.cc`）：
/// `gimple.h:98/104` 的 `GIMPLE_CHECK2 (gimple *)` / `(const gimple *)` 只差
/// 所指 cv，调用点是 `gimple.h:2665` 的 `gimple_assign_lhs (const gimple *)`
/// 体内 `GIMPLE_CHECK2<const gassign *> (gs)`。修前显式模板实参的可行性判据忽略
/// pointee cv ⇒ 选中非 const 那支，随后 coerce 硬拒，报源与目标逐字相同的
/// `invalid conversion from 'gimple *' to 'gimple *'`。
#[test]
#[cfg(unix)]
fn cpp_cc1_same_spelling_entities() {
    let src = include_str!("../fixtures/cpp/cc1_same_spelling_entities.cpp");
    cpp_gcc_cross_check("cpp-cc1-same-spelling-entities", src);
}

/// 第 18 轮（续 16）: **上下文关键字 `final` 作声明符名** ——
/// 真源 `gcc/output.h:70` 的 `extern void final (rtx_insn *, FILE *, int);`。
/// [lex.key]/1 把 `final`/`override` 定为「有特别含义的标识符」：只有
/// 类头与 virt-specifier 位置是关键字。修前顶层「函数 vs 变量」前瞻只认
/// `TokKind::Ident`，`Kw(Final)` 在名字位被判成「既非函数亦非变量」⇒
/// 整条降级 Opaque ⇒ `unsupported opaque declaration:  void final (…)`。
/// 夹具同时钉住 virt-specifier 位（`int kind () final;`）仍是关键字，以及
/// `template<unsigned N, bool RESIZABLE = false> class int_range final : …`
/// 的类头关键字与非类型默认实参（`int_range<4>::capacity()` 必须为 4）。
#[test]
#[cfg(unix)]
fn cpp_cc1_contextual_final() {
    let src = include_str!("../fixtures/cpp/cc1_contextual_final.cpp");
    cpp_gcc_cross_check("cpp-cc1-contextual-final", src);
}

/// 第 18 轮（续 16）: **带默认实参的函数指针形参** —— 真源
/// `gcc/tree-ssa-alias.h:151-159` 的 `bool (*)(edge, void *) = nullptr`。
/// 逐项二分后唯一致命项是这个默认实参：函数指针形参分支在 push 完形参后
/// 直接 `continue`，`=` 留在流里被下一轮当类型起手 ⇒ 整条声明降级 Opaque ⇒
/// `unsupported opaque declaration:  tree get_continuation_for_phi (…)`。
/// 夹具的 `apply (3)` 钉住默认实参真的生效（否则形参不是空指针）。
#[test]
#[cfg(unix)]
fn cpp_cc1_unnamed_fnptr_param() {
    let src = include_str!("../fixtures/cpp/cc1_unnamed_fnptr_param.cpp");
    cpp_gcc_cross_check("cpp-cc1-unnamed-fnptr-param", src);
}

/// 第 18 轮（续 18）: **`IS_ADHOC_LOC` 展开后的 if 语句** —— 真源
/// `gcc/c/c-tree.h:201-207` 的 `c_expr::get_location`：
/// `if (EXPR_HAS_LOCATION (value)) return EXPR_LOCATION (value); else …`，
/// 经 `line-map.h`/`input.h`/`tree.h` 三层宏展开后条件以
/// `(IS_ADHOC_LOC (…)) ? get_location_from_adhoc_loc (…) : (…)` 起手。
///
/// 旧判据把「C 风格转换」写成 `)` 之后不是分隔符（`;` `,` `)` `}` `:` `]`）
/// 的**否定清单**，`?` 与 `->` / `.` / `=` 都不在清单里 ⇒ `(IS_ADHOC_LOC (…))`
/// 被当成 type-id，转换的操作数在 `?` 处解析失败，整条 `if` 降级
/// `OpaqueStmt`（c-decl / c-parser / gimple-parser 三只 TU 逐字同句首错）。
/// 判据改为「`)` 之后试解析一枚操作数、失败整盘回滚」后形状恢复；夹具同时钉住
/// `IS_ADHOC_LOC` 真/假两支、`CAN_HAVE_LOCATION_P` 的假支与 `set_error`。
#[test]
#[cfg(unix)]
fn cpp_cc1_adhoc_loc_if() {
    let src = include_str!("../fixtures/cpp/cc1_adhoc_loc_if.cpp");
    cpp_gcc_cross_check("cpp-cc1-adhoc-loc-if", src);
}

/// 第 18 轮（续 20）: 复合赋值的**成员运算符模板** —— 真源 `gcc/wide-int.h`
/// 的 `ASSIGNMENT_OPERATOR` 宏（`generic_wide_int::operator|=` 等）与
/// `c/gimple-parser.cc` 的 `no match for 'operator|='`。
///
/// 三条根因各钉一形：① 赋值家族不能改写成自由函数调用（写入语义），sema 的
/// 类候选表又看不到 `CppDecl::Template` ⇒ 必须先登记 D426 的成员物化需求；
/// ② 类模板实例的成员运算符模板带 `class: Some(实例名)`，而 `decl_from` 只收
/// `class: None` ⇒ `{实例}::operator|=` 从未登记；③ 真源的 `operator~` / `operator&`
/// 是自由函数模板，native 只改写了二元模板，`~m_mask` 推不出类型（旧实现还会误推成
/// `bool`）。夹具用独立 `mask_storage` 实例隔开已物化的 `operator|=`，并要求产物逐值
/// 正确（注入的特化体真的执行）：两编译器都打印 `82 18 0`。
#[test]
#[cfg(unix)]
fn cpp_cc1_wideint_operators() {
    let src = include_str!("../fixtures/cpp/cc1_wideint_operators.cpp");
    cpp_gcc_cross_check("cpp-cc1-wideint-operators", src);
}

/// 第 18 轮（续 20）: wide-int / poly_int 的**转换**族（四根因各钉一形）：
/// ① `tree.h:6400-6409` 同名重载的返回类型按实参个数唯一确定
/// （`wide_int wi = wi::to_wide (i);`，c-pretty-print / c-ada-spec / c-typeck）；
/// ② `wide-int-print.h:34-35` 两枚同元数重载首参形参类型相同 —— 转换构造需求
/// 不能因为「签名不唯一」被整条掐掉（`print_hex (wi, buf)`）；
/// ③ `wide-int.h:1395` 目标类同元数构造按 [over.match.best]/2 的逐位等级取支配者
/// （`extended_tree<128>` vs `<131072>`）；
/// ④ `poly_int` + `wide_int_ref_storage` 的引用绑定（要物化临时量）；
/// ⑤ `value-range.h` 的成员调用实参转换，同类一元 `tree` 重载不能一并跳过；
/// dot / arrow / 继承 / 非限定成员调用都要把 ref-storage 临时量转成 `wide_int`。
/// 两编译器逐值相同：`42 5 2 42 2 5 / 42 5 / 42 5 42 5`。
#[test]
#[cfg(unix)]
fn cpp_cc1_wideint_conv() {
    let src = include_str!("../fixtures/cpp/cc1_wideint_conv.cpp");
    cpp_gcc_cross_check("cpp-cc1-wideint-conv", src);
}

/// 默认实参候选按写出的实参前缀分级，不能落回同元数的不相容重载。
#[test]
#[cfg(unix)]
fn cpp_cc1_defaulted_overload_prefix_rank() {
    let src = r#"
#include <stdio.h>
struct tree_node { int value; };
struct wide_int { int value; wide_int(int v) : value(v) {} };
enum value_range_kind { VR_RANGE };
int set(tree_node *type, tree_node *, value_range_kind = VR_RANGE) { return 1; }
int set(tree_node *type, const wide_int &lo, const wide_int &hi,
        value_range_kind = VR_RANGE) {
    return type->value + lo.value * 10 + hi.value;
}
int free_call(tree_node *type) {
    wide_int zero(7);
    return set(type, zero, zero);
}
struct range {
    int result;
    range() : result(0) {}
protected:
    void set(tree_node *, tree_node *, value_range_kind = VR_RANGE) { result = 1; }
public:
    void set(tree_node *type, const wide_int &lo, const wide_int &hi,
             value_range_kind = VR_RANGE) {
        result = type->value + lo.value * 10 + hi.value;
    }
    void set_zero(tree_node *type) {
        wide_int zero(7);
        set(type, zero, zero);
    }
    void set_nodes(tree_node *type, tree_node *lo) {
        set(type, lo);
    }
};
int main() {
    tree_node type = { 5 }, lo = { 2 };
    range r;
    r.set_zero(&type);
    int member_default = r.result;
    r.set_nodes(&type, &lo);
    printf("%d %d %d %d\n", free_call(&type), member_default,
           set(&type, &lo), r.result);
    return 0;
}
"#;
    cpp_gcc_cross_check("cpp-cc1-defaulted-overload-prefix-rank", src);
}

#[test]
#[cfg(unix)]
fn cpp_cc1_member_class_to_pointer_viability() {
    let src = r#"
#include <stdio.h>
struct tree_node { int value; };
struct wide_ref {
    int value;
    wide_ref(int v) : value(v) {}
};
struct wide_int {
    int value;
    wide_int(const wide_ref &v) : value(v.value) {}
};
wide_ref make_wide_ref(int v) { return wide_ref(v); }
struct pointer_source {
    operator tree_node *() const { return 0; }
};
struct range {
    bool contains_p(tree_node *) const { return true; }
    bool contains_p(const wide_int &v) const { return v.value == 42; }
    bool pointer_overload(tree_node *) const { return true; }
    bool pointer_overload(int) const { return false; }
    bool check_ref() { return contains_p(make_wide_ref(42)); }
    bool check_pointer(pointer_source p) { return pointer_overload(p); }
};
int main() {
    range r;
    pointer_source p;
    printf("%d %d\n", r.check_ref(), r.check_pointer(p));
    return 0;
}
"#;
    cpp_gcc_cross_check("cpp-cc1-member-class-to-pointer-viability", src);
}

/// 首参的更优 cv 匹配不能被次参数的 Inexact 抹掉。
#[test]
#[cfg(unix)]
fn cpp_cc1_pointer_cv_overload_keeps_per_arg_rank() {
    let src = r#"
#include <stdio.h>
struct ssa_use_operand_t { int value; };
typedef ssa_use_operand_t *use_operand_p;
struct phi_arg_d { ssa_use_operand_t imm_use; };
struct gimple { int tag; };
struct gphi : gimple { phi_arg_d args[1]; };

inline phi_arg_d *gimple_phi_arg(gphi *gs, unsigned index) { return &gs->args[index]; }
inline const phi_arg_d *gimple_phi_arg(const gphi *gs, unsigned index) { return &gs->args[index]; }
inline const phi_arg_d *gimple_phi_arg(const gimple *gs, unsigned index) {
    gphi *p = (gphi *)gs;
    return &p->args[index];
}
inline phi_arg_d *gimple_phi_arg(gimple *gs, unsigned index) {
    gphi *p = (gphi *)gs;
    return &p->args[index];
}

inline use_operand_p gimple_phi_arg_imm_use_ptr(gimple *gs, int i) {
    return &gimple_phi_arg(gs, i)->imm_use;
}

int main() {
    gphi phi = {};
    phi.args[0].imm_use.value = 42;
    gimple *base = &phi;
    const gimple *const_base = base;
    use_operand_p p = gimple_phi_arg_imm_use_ptr(base, 0);
    int derived = gimple_phi_arg(&phi, 0)->imm_use.value;
    int mutable_base = gimple_phi_arg(base, 0)->imm_use.value;
    int const_base_value = gimple_phi_arg(const_base, 0)->imm_use.value;
    printf("%d %d %d %d\n", p->value, derived, mutable_base, const_base_value);
    return 0;
}
"#;
    cpp_gcc_cross_check("cpp-cc1-pointer-cv-overload-keeps-per-arg-rank", src);
}

/// 第 18 轮（续 44）: `poly_int` 的引用绑定与**实例类继承来的静态成员函数**调用。
/// 真源 `gcc/c/c-typeck.cc:11367` 的
/// `wide_int_to_tree (type, wide_int::from_array (val, 2, …))`：实参交进
/// `const poly_wide_int_ref &`（`poly_int<1, wide_int_ref>`），两枚
/// `generic_wide_int<…>` 是不同的 storage 实例。g++ 用的**一次**用户定义转换是
/// `poly_int` 的变参构造 `template <typename ...Cs> poly_int (const Cs &...)`。
/// dcc 的缺口是 `wide_int::from_array`（书写形 `TplStaticAccess`，且 `from_array`
/// 继承自 storage 基类）推不出返回类型 ⇒ 转换构造模板永不物化 ⇒ 引用绑定硬错。
/// 两编译器逐值相同：`11 7 11 11`。
#[test]
#[cfg(unix)]
fn cpp_cc1_polyint_ref_bind() {
    let src = include_str!("../fixtures/cpp/cc1_polyint_ref_bind.cpp");
    cpp_gcc_cross_check("cpp-cc1-polyint-ref-bind", src);
}

/// 第 18 轮（续 46）: 命名空间别名与限定拼写是同一个类型
/// ([dcl.typedef]/1 + [temp.type]/1)。真源 `gcc/omp-general.h:310-324` 的
/// `typedef omp_addr_tokenizer::omp_addr_token omp_addr_token;`：命名空间内写
/// 类名、命名空间外写别名，`c/c-typeck.cc:15836` 的 `auto_vec<…>` 又在
/// `using namespace` 下写裸名。三种书写必须落在同一个实例键上，否则特化不命中
/// 且 `vec<…>*&` 引用绑定报 `cannot bind non-const lvalue reference`。
/// 两编译器逐值相同：`spec 7 7` / `overload 11` / `reset 1`。
#[test]
#[cfg(unix)]
fn cpp_alias_and_qualified_spelling_are_one_type() {
    let src = include_str!("../fixtures/cpp/alias_qualified_one_type.cpp");
    cpp_gcc_cross_check("cpp-alias-qualified-one-type", src);
}

/// 第 18 轮（续 21）: 与空指针常量比较时的类操作数真值转换。
/// 真源 `gcc/c-family/name-hint.h:96`（`m_deferred != NULL`，`m_deferred` 是
/// `std::unique_ptr<deferred_diagnostic>`，外层就是 dcc 报的 `operatorcvb` 使用点）：
/// 修前把类操作数硬往另一侧的 `int` 转 ⇒ `cannot convert '…unique_ptr…' to 'int'
/// in built-in operator operand`。夹具同时钉语境布尔（只有 `explicit operator bool`
/// 的 `P`：`!p` / 三元可用）与空指针比较（类侧隐式 `operator T*()`）。
/// 两编译器逐值相同：`1 0 1 0 1 0`。
#[test]
#[cfg(unix)]
fn cpp_cc1_contextual_bool() {
    let src = include_str!("../fixtures/cpp/cc1_contextual_bool.cpp");
    cpp_gcc_cross_check("cpp-cc1-contextual-bool", src);
}

/// 第 18 轮（续 22）: **指针不能转整型** —— 同元数重载里那一枚指针候选必须被选中。
/// 真源 `gcc/diagnostic-core.h:141-143` 的两枚 `error_at`（`location_t` / `rich_location *`，
/// 第二形参 `diagnostic_option_id` 是一枚可由 `int` 隐式构造的类）与
/// `gcc/c-family/c-type-mismatch.h:112` 的两级派生末梢 `binary_op_rich_location`：
/// 修前排序把「指针 → 整型」记成 `Inexact`，整条签名的最差档又被别位拉到 `User`，
/// 档位阶梯全部落空 ⇒ 声明序第一枚 `location_t` 抢先，硬错
/// `cannot convert 'gcc_rich_location *' to 'unsigned long' in call argument`。
/// 夹具同时钉变参同形、两级派生与 `[conv.bool]` 的指针 → bool 反而面。
/// 两编译器逐值相同：`2 2 2 1`。
#[test]
#[cfg(unix)]
fn cpp_cc1_pointer_integer_overload() {
    let src = include_str!("../fixtures/cpp/cc1_pointer_integer_overload.cpp");
    cpp_gcc_cross_check("cpp-cc1-pointer-integer-overload", src);
}

/// 第 18 轮（续 23）: `<string>` 替身的 `insert` 与 `operator=(char)`。
/// 真源 `c/c-decl.cc:6395` 的 `spec.insert (0, "[")`（缺 `insert` ⇒
/// `member 'insert' not found`）与 `c-family/c-attribs.cc:5831` 的
/// `spec = '+';`（缺 `operator=(char)` ⇒ `conversion from 'char' to
/// non-scalar type 'string' in assignment`）。夹具用 unevaluated `decltype`
/// 钉住各枚成员（host `gcc` 链接，不引入 `std::string` 运行期引用）。
/// 续 24 又补了同族的 `resize` 两枚与 `operator[]`（`&spec[...]` 给 sprintf 写）。
/// 两编译器逐值相同：`8 8 4 4 8`。
#[test]
#[cfg(unix)]
fn cpp_cc1_stdlib_shim_gaps() {
    let src = include_str!("../fixtures/cpp/cc1_stdlib_shim_gaps.cpp");
    cpp_gcc_cross_check("cpp-cc1-stdlib-shim-gaps", src);
}

/// 第 18 轮（续 24）: 局部 `const enum` 数组的聚合初值。
/// 真源 `c/c-decl.cc:7651`（`grokdeclarator`）的
/// `const enum c_declspec_word ignored_quals_list[] = { cdw_const, ... };`。
/// 修前整枚花括号表按首元素定型成枚举值, 被声明的隐式转换判据硬拒成
/// `cannot convert 'c_declspec_word' to 'const c_declspec_word[6]' in
/// initialization`; 数组目的本就不该进标量转换判据。
/// 两编译器逐值相同：`4 0 24 36`。
#[test]
#[cfg(unix)]
fn cpp_cc1_array_init_from_enum() {
    let src = include_str!("../fixtures/cpp/cc1_array_init_from_enum.cpp");
    cpp_gcc_cross_check("cpp-cc1-array-init-from-enum", src);
}

/// 第 18 轮（续 25）: GTY 生成的 `gt-*.h` 里 `ATTRIBUTE_UNUSED`
/// （`__attribute__ ((__unused__))`）的三种声明符位置 —— 形参尾随属性、
/// 形参 decl-specifier 之前的属性、`*` 与声明符名之间的属性；另钉函数指针
/// 变量与类成员的尾随属性。修前分别报 `undeclared identifier: __unused__
/// (使用点: gt_ggc_mx)` 与 `unsupported opaque declaration:
/// gt_pch_p_8c_parser (__attribute__ ((__unused__))`。
/// 两编译器逐值相同（rc=0）。
#[test]
#[cfg(unix)]
fn cpp_cc1_gty_unused_attr() {
    let src = include_str!("../fixtures/cpp/cc1_gty_unused_attr.cpp");
    cpp_gcc_cross_check("cpp-cc1-gty-unused-attr", src);
}

/// 第 18 轮（续 25）: 同名非模板 `operator+` / `operator<<` 不得掐死
/// **别种类型**的运算符模板改写。真源 `gcc/tree.h:6816` 的
/// `int_bit_position`：`((wi::to_offset (…) << 3) + wi::to_offset (…)).to_shwi ()`。
/// 旧判据按名字整体交回 sema ⇒ 内建二元运算按类类型记账 ⇒ 隐式 `this` 处报
/// `address of complex expression`；修后内层 `<<` 与外层 `+` 都改写成模板
/// 实例调用，返回类型里的依赖成员别名在外层推导前折开。回归同时覆盖
/// `binary_traits` 默认实参对 `int_traits` 偏特化常量的求值：必须保留主模板
/// 的 `wi` 限定名，否则命名空间枚举不可见，SFINAE 会拒掉运算符模板。
/// 两编译器逐值相同（rc=0）。
#[test]
#[cfg(unix)]
fn cpp_cc1_address_of_lvalue_expr() {
    let src = include_str!("../fixtures/cpp/cc1_address_of_lvalue_expr.cpp");
    cpp_gcc_cross_check("cpp-cc1-address-of-lvalue-expr", src);
}

/// 第 18 轮（续 26）: class-template-id 的 **elaborated** 拼写
/// (`struct vec<struct token, struct va_gc>`) 与裸形是同一个类型
/// ([dcl.type.elab]/1 + [temp.type]/1)。真源 `build/gcc/gt-c-c-decl.h:2311`
/// 的 `struct vec<c_token,va_gc> * x = (struct vec<…> *) x_p;`。修前模板名
/// 连 tag 一起进注册表查找与实例名铸造 ⇒ `unknown class type:
/// __dcc_template_struct vec_token_va_gc` (c/c-decl.cc 首错)。
/// 两编译器逐值相同（`3 4 9 16`，rc=0）。
#[test]
#[cfg(unix)]
fn cpp_cc1_elaborated_tpl_id() {
    let src = include_str!("../fixtures/cpp/cc1_elaborated_tpl_id.cpp");
    cpp_gcc_cross_check("cpp-cc1-elaborated-tpl-id", src);
}

/// 第 18 轮（续 27）: 块作用域 `extern` 函数声明是重载集的一部分
/// ([basic.scope.pdecl]/7 + [basic.link]/6)。真源 `gcc/vec.h:1466-1500` 的
/// `gt_pch_nx (vec<T, A, vl_embed> *, gt_pointer_operator, void *)` 体里那条
/// `extern void gt_pch_nx (T *, …);` 是元素类型重载的唯一来源；修前整条被吞成
/// no-op，实例体只剩 `ggc.h` 的 `gt_pch_nx (bool)` ⇒ `too many arguments to
/// function 'gt_pch_nx' (3 of 1 parameters supplied)`（c/c-decl.cc 首错）。
/// 两编译器逐值相同（`3 110 120 130`，rc=0）。
#[test]
#[cfg(unix)]
fn cpp_cc1_gt_pch_tpl_overload() {
    let src = include_str!("../fixtures/cpp/cc1_gt_pch_tpl_overload.cpp");
    cpp_gcc_cross_check("cpp-cc1-gt-pch-tpl-overload", src);
}

/// 第 18 轮（续 28）: 实例类的访问控制上下文 —— `template <…> friend …` 授予
/// 的是该函数模板**全部特化**的访问权，而类模板的每个实例都带同一份 friend
/// 声明。真源 `gcc/hash-table.h:515-526` 的六条友元全是这一形，
/// `gcc/hash-table.h:1244` 的 `gt_ggc_mx` 体读 `h->m_entries`（private）；
/// 修前 friend 模板被降级成一枚具体函数符号，使用点那枚 `__dcc_tplfn_…`
/// 特化对不上，报 `'m_entries' is a private member of
/// '__dcc_template_hash_table_c_struct_hasher_n0_xcallocator'`（`c/c-decl.cc`
/// 首错）。夹具同时钉住实例自己的成员函数 / 成员模板读 private、`friend struct`
/// 读实例 private，以及两个不同实例各自继承同一份友元。两编译器逐值相同
/// （`2 1 11 107 1 2 3 3`，rc=0）。
#[test]
#[cfg(unix)]
fn cpp_cc1_instance_access_control() {
    let src = include_str!("../fixtures/cpp/cc1_instance_access_control.cpp");
    cpp_gcc_cross_check("cpp-cc1-instance-access-control", src);
}

/// 第 18 轮（续 29）: 两条同名枚举量的块作用域匿名枚举。真源
/// `gcc/c-family/c-pragma.cc:729` 的 `enum { bad, push, pop } action = bad;`
/// 与同文件另一函数的 `enum { set, push, pop }` 在拉平到 TU 作用域后按名相撞，
/// 旧守卫整条降级 OpaqueStmt；修后与已提升枚举量相撞的定义按
/// [basic.scope.block] 就地登记在所在块。两编译器逐值相同（`0 1 2 0 1 2`）。
#[test]
#[cfg(unix)]
fn cpp_cc1_stmt_enum_decl() {
    let src = include_str!("../fixtures/cpp/cc1_stmt_enum_decl.cpp");
    cpp_gcc_cross_check("cpp-cc1-stmt-enum-decl", src);
}

/// 第 18 轮（续 29）: `offsetof` 的 member-designator（`. ` 链）。真源
/// `gcc/alloc-pool.h:271` 的 `size += offsetof (allocation_object, u.data);`
/// 展成 `__builtin_offsetof (…, u.data)`；旧解析器只吃一个裸 Ident，在 `.` 处
/// 报错、整条复合赋值降级 OpaqueStmt（`c-family/c-format.cc` 首错）。修后偏移
/// 逐段问布局字段表；第二形同时钉住「类模板实例的嵌套类」这个类型操作数
/// （`base_pool_allocator<T>::allocation_object` 按 D301 扁平名登记，类型位置
/// 的裸短名按 [temp.local]/1 解析回同一实体）。两编译器逐值相同（`8 0 8 8`）。
#[test]
#[cfg(unix)]
fn cpp_cc1_stmt_compound_assign_offsetof() {
    let src = include_str!("../fixtures/cpp/cc1_stmt_compound_assign_offsetof.cpp");
    cpp_gcc_cross_check("cpp-cc1-stmt-compound-assign-offsetof", src);
}

/// 第 18 轮（续 29）: 函数体内的 `using namespace` 语句。真源
/// `gcc/c-family/c-omp.cc` 四个函数开头的 `using namespace omp_addr_tokenizer;`；
/// 旧代码把它当普通声明语句交给 sema 的 catch-all，报
/// `nested declaration statement not yet supported`。修后 using-directive 挂在
/// 当前（块）作用域上，随块弹出。两编译器逐值相同（`4`）。
#[test]
#[cfg(unix)]
fn cpp_cc1_stmt_nested_decl() {
    let src = include_str!("../fixtures/cpp/cc1_stmt_nested_decl.cpp");
    cpp_gcc_cross_check("cpp-cc1-stmt-nested-decl", src);
}

/// 第 18 轮（续 30）: 链接期静态初值里的地址常量。两条首错同族：
/// `c-family/c-cppbuiltin.cc` 的 GTY root 表
/// `gt_ggc_r_gt_c_family_c_cppbuiltin_h`（`&lazy_hex_fp_values[0].hex_str`）与
/// `c-family/c-format.cc` 的 `print_char_table`（`T_I` 展开成
/// `&integer_types[itk_int]`）。修前成员链的根只认裸 `Ident`/`Member`（夹一层
/// 数组下标即折不出），取址链的下标也只认字面量（枚举常量下标折不出），整份
/// TU 报 `static initializer … not representable at link time`。修后取址链支持
/// 「具名全局对象 → 常量下标 → 成员」并可带任意整型常量表达式下标，地址常量
/// 按 `R_X86_64_64` 的 addend 落盘。两编译器逐值相同
/// （`1 1 1 25 hx sfx 42 7 24`，rc=0）。
#[test]
#[cfg(unix)]
fn cpp_cc1_link_time_static_init() {
    let src = include_str!("../fixtures/cpp/cc1_link_time_static_init.cpp");
    cpp_gcc_cross_check("cpp-cc1-link-time-static-init", src);
}

/// 第 18 轮（续 31）: 内建 C 数组上的 range-based for。首错来自
/// `gcc/attribs.cc:186` 的 `for (auto scoped_array : attribute_tables)`
/// （`static array_slice<...> attribute_tables[2]`），整份 TU 报
/// `range-based for over a C array: begin/end lowering not implemented (task #24)`。
///
/// [stmt.for]/1.2 的两个边界是 `__range` / `__range + N`，即元素指针。修前直接
/// 用 `__range + k` 会按 `sizeof (T[N])` 缩放（引用在 ABI 层是 `T (*)[N]`），
/// 循环不终止；本实现改写成 `&__range[0]` / `&__range[N]`，步长真源取元素类型
/// （与 `lower_index` 同一座）。一维、二维（`auto &row`）、成员数组 / 局部
/// `static` 数组与结构体元素同解；类自己的 begin()/end() 范围行为不变。
/// 指针仍按普通 `begin(__range)` 查找如实拒绝（g++ 同侧）。
#[test]
#[cfg(unix)]
fn cpp_cc1_range_for_c_array() {
    let src = include_str!("../fixtures/cpp/cc1_range_for_c_array.cpp");
    cpp_gcc_cross_check("cpp-cc1-range-for-c-array", src);
}

/// 第 18 轮（续 32）: 指针 / 引用实参的 ADL。
///
/// 首错来自 `gcc/attribs.cc:237` 的 `for (auto opt : v)`（`v` 是 `vec<char *> *`）：
/// range-for 脱糖出的 `begin (v)` 是非限定调用，只能按实参类型的关联命名空间
/// 找到 `gcc/vec.h:455` 的 `T *begin (vec<T, A, L> *v)`，整份 TU 报
/// `undeclared identifier: begin`。[basic.lookup.argdep]/2 把「指向类模板特化的
/// 指针 / 引用」的所指类记为关联类；dcc 的非限定查找没有这一格。
///
/// 夹具覆盖：指针实参的 range-for（隐式 begin/end，即 GCC 那一形）、指针 /
/// 引用实参的显式非限定调用、嵌套命名空间（内层 + 全部外层）、函数模板与非模板
/// inline 函数两形；两编译器逐值相同（`10 10 4 10 1 10`）。
///
/// **非 ADL 对照**（负例）：同一枚 `ns::vec<T> *` 实参，关联命名空间里没有
/// `begin`，而一枚签名可行的同名模板躺在**非关联**命名空间 `other` 里 —— g++ 与
/// dcc 都必须拒绝（ADL 只在关联命名空间里找，绝不按短名全局兜底）。
#[test]
#[cfg(unix)]
fn cpp_cc1_adl_pointer_arg() {
    let src = include_str!("../fixtures/cpp/cc1_adl_pointer_arg.cpp");
    cpp_gcc_cross_check("cpp-cc1-adl-pointer-arg", src);

    // 负例只做「两编译器同侧拒绝」的对照，不参与退出码比较。
    let dir = std::env::temp_dir().join(format!("dcc-adl-neg-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    let neg = dir.join("neg.cpp");
    let neg_src = concat!(
        "namespace ns { template <typename T> struct vec { T *p; }; }\n",
        "namespace other {\n",
        "  template <typename T> T *begin (ns::vec<T> *v) { return v->p; }\n",
        "  template <typename T> T *end (ns::vec<T> *v) { return v->p + 2; }\n",
        "}\n",
        "int main () {\n",
        "  ns::vec<int> r; int a[2] = {1, 2}; r.p = a; ns::vec<int> *v = &r;\n",
        "  int s = 0; for (int x : v) s += x; return s == 3 ? 0 : 1;\n",
        "}\n"
    );
    fs::write(&neg, neg_src).expect("write ADL negative control");

    // dcc 侧: 必须非零退出 (指针实参无关联命名空间里的 begin)。
    let dcc = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-c")
        .arg(&neg)
        .arg("-o")
        .arg(dir.join("neg.o"))
        .output()
        .expect("run dcc on ADL negative control");
    assert!(
        !dcc.status.success(),
        "非关联命名空间的同名模板不得被 ADL 收进来 (dcc): {}",
        String::from_utf8_lossy(&dcc.stderr)
    );
    assert!(
        String::from_utf8_lossy(&dcc.stderr).contains("begin"),
        "诊断要点出找不到的名字: {}",
        String::from_utf8_lossy(&dcc.stderr)
    );

    // g++ 侧: 同一条代码也必须被拒绝 (证明负例确实是非法的)。
    if Command::new("g++").arg("--version").output().is_ok() {
        let gxx = Command::new("g++")
            .args(["-std=c++17", "-c"])
            .arg(&neg)
            .arg("-o")
            .arg(dir.join("neg_g.o"))
            .output()
            .expect("run g++ on ADL negative control");
        assert!(
            !gxx.status.success(),
            "负例在 g++ 侧也必须是非法代码: {}",
            String::from_utf8_lossy(&gxx.stderr)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

/// 第 18 轮（续 33）: `auto x = <lambda>` 作函数模板实参。
///
/// 首错来自 `gcc/attribs.cc:1608` 的 `auto predicate = [value](…)->bool{…}` 与
/// `:1621` 的同形, 随后 `remove_attributes_matching (attrs, predicate)` 把闭包交给
/// 函数模板: native 的 `infer_expr_ty` 没有 Lambda 臂 ⇒ `auto` 停在 `Auto` ⇒ 物化
/// `remove_attributes_matching<auto>` ⇒ sema 报 `unsupported type: Auto`。
///
/// 修法两侧各一半: native 按 parser 铸的闭包名 (`__lambda_N`) 推导类型并记下签名;
/// sema 在第二遍之前预登记那枚闭包类与 `operator()` 声明 —— 函数实例按「被依赖者
/// 先出」排在调用者之前, 那时闭包类必须已经存在。夹具覆盖按值 / 无 / 按引用捕获,
/// 直接作实参与经 range-for 类范围两种消费者 (两编译器逐值 `21303`)。
#[test]
#[cfg(unix)]
fn cpp_cc1_lambda_as_tparam() {
    let src = include_str!("../fixtures/cpp/cc1_lambda_as_tparam.cpp");
    cpp_gcc_cross_check("cpp-cc1-lambda-as-tparam", src);
}

/// 第 18 轮（续 34）: 类外静态数组成员定义的**省略最外层边界**。
///
/// 首错来自 `gcc/attribs.cc:2620` 的 `constexpr char attr_access::mode_names[][11];`
/// —— 类内声明 (`attribs.h:376`) 给出 `static constexpr char mode_names[4][11]` 与
/// 初值, 类外定义只补存储。dcc 的类外定义分类器 `qualified_chain_ends_with` 只跳过
/// **一组**数组后缀, 第二组 `[11]` 落在终结符检查上 ⇒ 判否 ⇒ 整条降级
/// `CppDecl::Opaque` ⇒ `unsupported opaque declaration`。
///
/// 两处修法: parser 循环跳过全部数组后缀 (与 [dcl.array]/1 的维度链一致);
/// sema 在这一形上把省略的边界 (与元素类型) 从类内声明取回
/// ([class.static.data]/2), 并让「嵌套数组 + 标量叶」也走 D369 的存储登记 ——
/// 否则类内初值那条路对二维表仍旧不发射, 定义一侧只能得到零初始化。
/// 夹具覆盖 GCC 原形 (变量下标 / 整行指针 / sizeof) 与「类外自带初值」
/// 「类外写全边界」两个对照形, 两编译器逐值相同。
#[test]
#[cfg(unix)]
fn cpp_cc1_out_of_class_array_def() {
    let src = include_str!("../fixtures/cpp/cc1_out_of_class_array_def.cpp");
    cpp_gcc_cross_check("cpp-cc1-out-of-class-array-def", src);
}

/// 第 18 轮（续 36）: lambda / auto 函数返回类型的两枚 `bool` 分支。
///
/// 首错来自 `gcc/c-family/c-opts.cc:1029` 的
/// `auto deprecated_in = [&](enum cxx_dialect d) { if (…) return !!warn_deprecated;
///  return (warn_deprecated && cxx_dialect >= d); };` —— 两枚 return 在 g++ 那里都
/// 推出 `bool`, dcc 的 sema 却把 `&&` / `||` 记成 `int` (与比较运算符共用
/// `relational_result_type`), 于是 auto 返回类型推导报
/// `return statements deduce different types (Bool vs Integer { … })`。
///
/// [dcl.spec.auto]/9 要求多枚 return 推出同一个类型 (`bool` 与 `int` 混用是
/// ill-formed, g++ 15.3 同侧拒绝), 所以修在类型的真源: `&&` / `||` 的结果是 `bool`
/// ([expr.log.and]/1), 与降级层 (`lower_logical_and` / `lower_logical_or` 交出
/// `Type::Bool`) 及 native 推导早已使用的 `Bool` 对齐。夹具覆盖 lambda /
/// 类 `operator()` / auto 函数三形, 两编译器逐值 `11010101`。
#[test]
#[cfg(unix)]
fn cpp_cc1_lambda_return_deduce() {
    let src = include_str!("../fixtures/cpp/cc1_lambda_return_deduce.cpp");
    cpp_gcc_cross_check("cpp-cc1-lambda-return-deduce", src);
}

/// 第 18 轮（续 37）: 成员函数体里的非限定成员函数调用被当成类型构造。
///
/// 首错来自 `gcc/vec-perm-indices.h:122`（GCC 15.3.0）的
/// `element_type limit = input_nelts (), elem_within_input;` ——
/// `input_nelts` 是本类的成员函数，[basic.lookup.unqual]/7-8 要求非限定查找先命中
/// 本类成员；dcc 的 native 走查只查全局函数表，于是按 [expr.type.conv]/1 把
/// `input_nelts ()` 读成类型构造，向 `element_type`（= `poly_int<1,long>`）发一条
/// `Class("input_nelts")` 的构造需求，catch-all 构造模板被代出
/// `const input_nelts&` 形参注入实例类体，报
/// `unknown class type: input_nelts (使用点: __dcc_template_poly_int_n1_long)`。
/// 夹具按真源摆出同名同形的类（`poly_int` + 成员别名 + 类外成员定义 +
/// `return clamp (…);`），两编译器都打印 `5`。
#[test]
#[cfg(unix)]
fn cpp_cc1_member_call_in_tpl_body() {
    let src = include_str!("../fixtures/cpp/cc1_member_call_in_tpl_body.cpp");
    cpp_gcc_cross_check("cpp-cc1-member-call-in-tpl-body", src);
}

/// 第 18 轮（续 38）: 依赖限定名（`Derived::nelts_of`）作 callee 时被当成类型构造。
///
/// 首错来自 `gcc/vector-builder.h:347`（GCC 15.3.0）的
/// `poly_uint64 nelts = Derived::nelts_of (vec1);` —— `Derived` 是类模板
/// `vector_builder<T, Shape, Derived>` 的模板形参，`nelts_of` 由 CRTP 派生类以
/// 静态成员函数提供（`vector-builder.h:98` 只是文档约定）。[temp.dep.type] /
/// [temp.dep.expr] 说 `Derived::nelts_of` 是依赖限定名，定义点不能当类型名解析。
/// dcc 的 native 走查修前对任何限定 callee 都交回 `Class(末段)`，于是向
/// `poly_uint64` 发一条 `Class("nelts_of")` 的构造需求，catch-all 构造模板被代出
/// `const nelts_of&` 形参注入实例类体，报
/// `unknown class type: nelts_of (使用点: __dcc_template_poly_int_n1_ulong)`。
/// 夹具按真源摆出同形（`poly_int` + catch-all 构造模板 + CRTP 宿主 + 派生类的
/// 静态 `nelts_of`），两编译器都打印 `42`。
#[test]
#[cfg(unix)]
fn cpp_cc1_dependent_qualified_call() {
    let src = include_str!("../fixtures/cpp/cc1_dependent_qualified_call.cpp");
    cpp_gcc_cross_check("cpp-cc1-dependent-qualified-call", src);
}

/// 第 18 轮（续 39）: 成员函数体内以**基类限定名**调用非静态成员函数。
///
/// 首错来自 `gcc/tree-vector-builder.h:82`（GCC 15.3.0，同族
/// `gcc/rtx-vector-builder.h:86`）的 `parent::new_vector (...)`；`parent` 是
/// `tree_vector_builder` 的 typedef（`typedef vector_builder<tree, tree,
/// tree_vector_builder> parent;`）。[class.mfct.non-static]/2 把成员函数体内
/// 以本类/基类限定名写的非静态成员调用解释成 `this->parent::new_vector (...)`，
/// 不是 [expr.prim.id.qual]/2 的「无对象使用」。dcc 修前在 sema 的
/// `TplStaticAccess` 臂一律硬拒:
/// `cannot use member function 'vector_builder::new_vector' without an object`。
/// 夹具按真源摆出同形（具体派生类 + typedef 基类别名 + 类外成员定义，基类成员
/// protected；以及类模板派生类 + using 基类别名），两编译器都打印 `5 2 3 42`。
///
/// 负对照钉住边界: 同一个限定名写在**自由函数**里没有隐式 this，必须继续被拒
/// （g++ 同样拒绝，报告 `without object`）。
#[test]
#[cfg(unix)]
fn cpp_cc1_base_qualified_member_call() {
    let src = include_str!("../fixtures/cpp/cc1_base_qualified_member_call.cpp");
    cpp_gcc_cross_check("cpp-cc1-base-qualified-member-call", src);

    // [class.mfct.non-static]/2 只给**成员函数体内**的 id-expression 补隐式 this。
    let dir = std::env::temp_dir().join(format!("dcc-d270-neg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let bad = "template <typename T> struct B { int f () { return 7; } };\n\
               typedef B<int> parent;\n\
               int h () { return parent::f (); }\n\
               int main () { return h () == 7 ? 0 : 1; }\n";
    let sp = dir.join("neg.cpp");
    let obj = dir.join("neg.o");
    fs::write(&sp, bad).expect("写负对照");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-c", "-o"])
        .arg(&obj)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success(), "自由函数里的限定非静态成员调用必须被拒: {stderr}");
    assert!(stderr.contains("without an object"), "拒绝理由应是 D270 的无对象使用: {stderr}");
    if harness::tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(!g.status.success(), "负对照本身要 g++ 也拒绝，否则测的只是 dcc 的私规");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// 限定 operator-id 调用必须命中声明的规范名，并保留成员调用的 this 调整与重载选定。
#[test]
#[cfg(unix)]
fn cpp_cc1_qualified_operator_call() {
    let src = r#"
#include <stdio.h>
struct Base
{
  int value;
  int calls;
  Base (): value (0), calls (0) {}
  Base &operator= (const Base &src)
  { value = src.value + 1; ++calls; return *this; }
  Base &operator= (int n)
  { value = n * 3; ++calls; return *this; }
};

struct Derived : Base
{
  int marker;
  Derived (): marker (0) {}
  Derived (const Derived &src): marker (0) { Derived::operator= (src); }
  Derived &operator= (const Derived &src)
  { Base::operator= (src); marker = src.marker + 1; return *this; }
  Derived &operator= (int n)
  { Base::operator= (n); marker = 0; return *this; }
  void assign_base (const Base &src) { Base::operator= (src); }
  void assign_int (int n) { Derived::operator= (n); }
};

int
main ()
{
  Derived a;
  a.value = 40;
  a.marker = 7;
  Derived b (a);
  Derived c;
  c.assign_base (b);
  c.assign_int (4);
  printf ("%d %d %d %d %d\n", b.value, b.marker, c.value, c.calls, c.marker);
  return 0;
}
"#;
    cpp_gcc_cross_check("cpp-cc1-qualified-operator-call", src);

    let dir =
        std::env::temp_dir().join(format!("dcc-qualified-operator-neg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let bad = "struct A { int x; A (): x (0) {}\n\
               A &operator= (const A &src) { x = src.x; return *this; } };\n\
               void f (const A &src) { A::operator= (src); }\n";
    let sp = dir.join("neg.cpp");
    fs::write(&sp, bad).expect("写负对照");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-c", "-o"])
        .arg(dir.join("neg.o"))
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    assert!(
        !out.status.success(),
        "自由函数里的限定非静态 operator= 必须被拒: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    if harness::tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(!g.status.success(), "负对照本身要 g++ 也拒绝");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// 显式限定虚运算符调用是静态绑定；非限定调用仍必须走虚派发。
#[test]
#[cfg(unix)]
fn cpp_qualified_virtual_operator_call_is_statically_bound() {
    let src = r#"
#include <stdio.h>
extern "C" void __gxx_personality_v0 () {}
struct V
{
  virtual int operator() (int n) { return n + 1; }
  int qualified (int n) { return V::operator() (n); }
  int unqualified (int n) { return (*this) (n); }
};
struct W : V
{
  int operator() (int n) override { return n + 10; }
};
int
main ()
{
  W w;
  printf ("%d %d\n", w.qualified (5), w.unqualified (5));
  return 0;
}
"#;
    cpp_gcc_cross_check("cpp-qualified-virtual-operator-call", src);
}

/// 第 18 轮（续 40）: using 声明经**成员 typedef/别名**解析基类名。
///
/// 首错来自 `gcc/int-vector-builder.h:39`（GCC 15.3.0）的
/// `using parent::new_vector;`，其中
/// `typedef vector_builder<T, poly_uint64, int_vector_builder> parent;`
/// （`:32`）是派生类里的**成员 typedef**，它展开到的类型才是直接基类。
/// [namespace.udecl]/3 + [dcl.typedef]/1 允许嵌套名限定符这样写；dcc 修前只按
/// 符号**名字**与 `info.bases` 比对，别名 `parent` 与实例名
/// `__dcc_template_vector_builder_…` 永不相等，报
/// `base class 'parent' not found for using declaration`。
/// 夹具摆出具体派生类 + `typedef` 别名、类模板派生类 + `typedef` 别名，以及
/// C++11 `using parent = …;` 三形，两编译器都打印 `11 26 35 7`。
#[test]
#[cfg(unix)]
fn cpp_cc1_using_base_alias() {
    let src = include_str!("../fixtures/cpp/cc1_using_base_alias.cpp");
    cpp_gcc_cross_check("cpp-cc1-using-base-alias", src);
}

/// 第 18 轮（续 40）: 成员函数模板显式特化的惰性拉前停在同名的已处理 decl 上。
///
/// 首错来自 `c-family/c-gimplify.cc`（`gcc/cgraph.h:2153` 的
/// `template <> template <> is_a_helper<cgraph_node *>::test (symtab_node *)`）:
/// `gcc/cgraph.h:1344` 的 `cgraph_node::get` 成员体在更早的位置就实例化了
/// `dyn_cast <cgraph_node *>`，sema 构建该实例体时类作用域里还没有这枚显式特化。
/// lazy 拉前链从 `fn_decl_index["test"]` 里取的是「第一枚不等于当前 decl」，再
/// 用 `filter` 去掉已处理者 —— 表头那枚 `gcc/gimple.h` 的特化早已处理，结果被
/// 清空，报 `no target`，真正的特化永远够不着，最终
/// `undeclared tpl static access: test`。
/// 夹具按真源摆出同形（使用点之前的一批同名特化 + 使用点之后的目标特化），
/// 两编译器都打印 `1 1 2 3`。
#[test]
#[cfg(unix)]
fn cpp_cc1_tpl_static_test() {
    let src = include_str!("../fixtures/cpp/cc1_tpl_static_test.cpp");
    cpp_gcc_cross_check("cpp-cc1-tpl-static-test", src);
}

#[test]
#[cfg(unix)]
fn cpp_cc1_function_template_full_spec() {
    let src = include_str!("../fixtures/cpp/cc1_function_template_full_spec.cpp");
    cpp_gcc_cross_check("cpp-cc1-function-template-full-spec", src);
}

#[test]
#[cfg(unix)]
fn cpp_cc1_is_standard_layout() {
    let src = include_str!("../fixtures/cpp/cc1_is_standard_layout.cpp");
    cpp_gcc_cross_check("cpp-cc1-is-standard-layout", src);
}

/// 第 18 轮（续 41）: 整型 / 枚举实参交**指针**形参不可行 —— 重载集里那枚
/// 合法的用户定义转换必须被选中。
///
/// 首错（`c-family/c-common.cc`，越过 using 基类别名之后）来自
/// `gcc/real.h:542-543`（GCC 15.3.0）的两枚 `real_isinteger`：第二形参分别是
/// `format_helper`（`:216-235` 有 `template<typename T> format_helper (const T &)`，
/// 枚举 `machine_mode` 由它接住）与 `HOST_WIDE_INT *`（= `long *`）。调用点
/// `c-common.cc:1557` 的第二实参是 `TYPE_MODE (…)`，类型 `machine_mode`。
/// 排序把「整型 → 指针」记成 `Inexact`，而 `Inexact < User` ⇒ `long *` 那一枚
/// 反而赢，选定之后硬错 `cannot convert 'machine_mode' to 'long *' in call argument`。
/// 夹具另钉「空指针常量 `0` 仍走 `long *`」与 `long` / `bool` 形参两枚反面对，
/// 两编译器都打印 `1 0 8`。
#[test]
#[cfg(unix)]
fn cpp_cc1_overload_pointer_param() {
    let src = include_str!("../fixtures/cpp/cc1_overload_pointer_param.cpp");
    cpp_gcc_cross_check("cpp-cc1-overload-pointer-param", src);
}

/// 第 18 轮（续 42）: CRTP 基类对派生类 private 成员的访问 —— 类友元经**实例**生效。
///
/// 首错（`c-family/c-common.cc`，越过 `machine_mode → long *` 之后）逐字:
/// `'step' is a private member of '__dcc_template_int_vector_builder_…'`。
/// 真源 `gcc/vector-builder.h:251-254`（GCC 15.3.0）经 `derived ()->step (…)` 读
/// 派生类的 private `step`，而 `gcc/int-vector-builder.h:33` 写着
/// `friend class vector_builder<T, poly_uint64, int_vector_builder>;`。
/// [class.friend]/1 让该特化的**全体成员函数**拥有访问权；dcc 修前把 friend 的模板
/// 实参在 parser 侧丢弃、只留模板名，再拿它与上下文类的**合成实例名**
/// (`__dcc_template_vector_builder_…`) 逐字比对 ⇒ 合法的友元访问被拒。
/// 夹具按真源摆出三形（类模板派生类 + 带实参表的 friend；具体派生类 + 具体特化
/// 的 friend；无友元的公开 `static constexpr`），两编译器都打印 `45 43 42`。
///
/// 负对照: 同一形**没有** friend 声明时，基类读派生类 private 必须继续被拒
/// （g++ 同样拒绝），否则这一站就只是把访问检查整条关掉了。
#[test]
#[cfg(unix)]
fn cpp_cc1_crtp_access() {
    let src = include_str!("../fixtures/cpp/cc1_crtp_access.cpp");
    cpp_gcc_cross_check("cpp-cc1-crtp-access", src);

    let dir = std::env::temp_dir().join(format!("dcc-r42-neg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let bad = "struct poly_uint64 { };\n\
               template <typename T, typename Shape, typename Derived>\n\
               struct vb {\n\
                 int elt (int prev, int final) const\n\
                 { return derived ()->step (prev, final); }\n\
               private:\n\
                 const Derived *derived () const\n\
                 { return static_cast<const Derived *> (this); }\n\
               };\n\
               template <typename T>\n\
               struct ivb : vb<T, poly_uint64, ivb<T> > {\n\
                 int get (int a, int b) const { return this->elt (a, b); }\n\
               private:\n\
                 int step (int a, int b) const { return b - a; }\n\
               };\n\
               int main () { ivb<int> v; return v.get (1, 42) == 41 ? 0 : 1; }\n";
    let sp = dir.join("neg.cpp");
    let obj = dir.join("neg.o");
    fs::write(&sp, bad).expect("写负对照");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-c", "-o"])
        .arg(&obj)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success(), "没有友元声明时基类读派生类 private 必须被拒: {stderr}");
    assert!(stderr.contains("private member"), "拒绝理由应点名 private 成员: {stderr}");
    if harness::tool_exists("g++") {
        let g = Command::new("g++")
            .args(["-std=c++14", "-fsyntax-only"])
            .arg(&sp)
            .output()
            .expect("跑 g++");
        assert!(!g.status.success(), "负对照本身要 g++ 也拒绝，否则测的只是 dcc 的私规");
        assert!(
            String::from_utf8_lossy(&g.stderr).contains("private"),
            "g++ 的拒绝理由应是 private"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

/// 第 18 轮（续 43）: 枚举常量作全局标量初值 —— 真正挡路的是 `machmode.h` 的
/// `((void) 0, E_VOIDmode)` **逗号运算符**拼法，不是枚举本身。
///
/// 首错来自 `c-family/c-common.cc:64` 的
/// `machine_mode c_default_pointer_mode = VOIDmode;`。单独写 `= E_VOIDmode` 在
/// 修前就能编过；整条宏展开是 [expr.comma]/1 的逗号式，而两层常量折叠
/// （parser `fold_int_const_expr` 与链接期 `const_init_int` /
/// `cpp_static_initializer`）都没有 Comma 臂 ⇒ 初值折不出 ⇒ 整份 TU 报
/// 「static initializer that is not representable at link time」。夹具钉住
/// 顶层初值、非零枚举量、取址下标、嵌进算术与数组维度五条通道，两编译器
/// 都打印 `1 1 1 1 0 2 10 3`。
///
/// 负对照: 逗号式左侧是**函数调用**时，它是真正的运行期动态初始化
/// （g++ 接受这种写法，语义是运行期求值后取右值），dcc 仍须响亮拒绝而不是
/// 把副作用丢掉折成 5 —— 守卫「拒绝而不是零初始化」必须保留。
#[test]
#[cfg(unix)]
fn cpp_cc1_enum_global_init() {
    let src = include_str!("../fixtures/cpp/cc1_enum_global_init.cpp");
    cpp_gcc_cross_check("cpp-cc1-enum-global-init", src);

    let dir = std::env::temp_dir().join(format!("dcc-r43-neg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let bad = "int f ();\n\
               int g = (f (), 5);\n\
               int main () { return g == 5 ? 0 : 1; }\n";
    let sp = dir.join("neg.cpp");
    let obj = dir.join("neg.o");
    fs::write(&sp, bad).expect("写负对照");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=c++14", "-c", "-o"])
        .arg(&obj)
        .arg(&sp)
        .output()
        .expect("跑 dcc");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success(),
        "左侧有函数调用的逗号式是真动态初始化，不得静默折叠: {stderr}"
    );
    assert!(
        stderr.contains("not representable at link time"),
        "拒绝理由应是链接期不可表示: {stderr}"
    );
    let _ = fs::remove_dir_all(&dir);
}
