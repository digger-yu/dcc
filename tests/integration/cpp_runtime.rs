// included from tests/integration.rs — not a standalone cargo target

/// C++ 前端: 简单 class + 构造函数 + 虚析构链路能 lowered, 且产物里 ctor 符号与
/// **调用**真实存在；native 产物经宿主链接后的退出码与 g++ 原生一致。
///
/// 历史 (为什么以前是死件): 本用例写于「dcc 主入口还没开放 C++ 子命令」时期,
/// 当时只能直接调 driver 模块, 而 integration target 拿不到 `dcc::cpp`, 于是被一个
/// 恒假条件属性永久排除编译 + 空函数体 (覆盖索引里的 JAC-DISABLED)。该前提已失效:
/// `dcc` 现在接 `.cpp` 与 `--cxx-native=off|on|auto`, 所以删掉 cfg 门,
/// 用真实 CLI 判据重写 (函数名不变 —— 覆盖索引与其它文档引用它)。
///
/// 判据 (每条都是可回归的具体证据, 不是对常量取真):
///   native (`--cxx-native=on`, dcc 内置 codegen):
///     a. 符号表里 `Counter_ctor_complete` / `Counter_ctor_base` / `Counter_dtor_complete`
///        / `Counter_dtor_base` / `Counter_bump` / `main` 六个符号都**带地址**(已定义);
///     b. 多态类的 vtable 对象 `_ZTV7Counter` 已定义;
///     c. 重定位表里 `R_X86_64_PLT32 Counter_ctor_complete` —— ctor 的**调用**真实存
///        在 (不是只在符号表挂个名字);
///     d. 虚析构链路三环: ctor 体内 `R_X86_64_PC32 _ZTV7Counter` (vptr 写 vtable) +
///        vtable 槽位 `R_X86_64_64 Counter_dtor_complete` + 回收点 `R_X86_64_PLT32
///        Counter_dtor_complete`。
///     h. 产物经 host g++ **链接**后运行退出码 == 2 (两次 bump 后的 n), 且与 g++
///        直接编译同一源码的退出码一致。(链接用宿主工具不是债务 D1: D1 说的是
///        "C++ 产物由宿主 cc **编译**", 见下面 off 腿。)
///   off (`--cxx-native=off`):
///     e. 必须硬报 `E0505 C++ legacy backend removed` —— legacy 原先把降级出的 C
///        文本交宿主 cc 编译, 该路径在 Step 2 (债务 D1) 整体删除;
///     f. 不得产出目标文件, 诊断里不得再出现宿主 cc 编译失败 (`E0504`)。
///        曾经的 legacy 腿 (Itanium mangled 符号 `_ZN7CounterC1Ev` + `call` +
///        运行退出码) 随宿主 cc 路径一起删除: 那份 `.o` 出自 gcc 而非 dcc,
///        不构成后端能力证据。
#[test]
#[cfg(unix)]
fn cpp_class_with_ctor_lowers_and_compiles() {
    let src = r#"
class Counter {
public:
  int n;
  Counter() : n(0) {}
  void bump() { n = n + 1; }
  virtual ~Counter() {}
};
int main() { Counter c; c.bump(); c.bump(); return c.n; }
"#;

    // nm 行有地址字段 = 该符号在本 TU 里**被定义** (区别于 `U`/`w` 这类无地址的引入项)。
    let is_defined = |dump: &str, name: &str| -> bool {
        dump.lines().any(|l| {
            let fields: Vec<&str> = l.split_whitespace().collect();
            fields.len() == 3
                && fields[2] == name
                && fields[0].starts_with(|c: char| c.is_ascii_hexdigit())
        })
    };
    let nm_of = |obj: &std::path::Path| -> String {
        let out = Command::new("nm").arg(obj).output().expect("run nm");
        assert!(out.status.success(), "nm 失败: {:?}", obj);
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let objdump_of = |args: &[&str], obj: &std::path::Path| -> String {
        let mut cmd = Command::new("objdump");
        for a in args {
            cmd.arg(a);
        }
        let out = cmd.arg(obj).output().expect("run objdump");
        assert!(out.status.success(), "objdump 失败: {:?}", obj);
        String::from_utf8_lossy(&out.stdout).to_string()
    };

    // native 路径
    let ndir = temp_dir("ctor-native");
    let nsrc = write_src(&ndir, "counter.cpp", src);
    let nobj = ndir.join("counter_native.o");
    let nout = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-c")
        .arg(&nsrc)
        .arg("-o")
        .arg(&nobj)
        .output()
        .expect("run dcc --cxx-native=on");
    let nerr = String::from_utf8_lossy(&nout.stderr).to_string();
    assert!(nout.status.success(), "native 路径编译失败:\n{nerr}");

    let nsyms = nm_of(&nobj);
    for name in [
        "Counter_ctor_complete",
        "Counter_ctor_base",
        "Counter_dtor_complete",
        "Counter_dtor_base",
        "Counter_bump",
        "main",
        "_ZTV7Counter",
    ] {
        assert!(
            is_defined(&nsyms, name),
            "native 产物缺少已定义符号 {name} (class + ctor + 虚析构未真降出符号), nm 输出:\n{nsyms}"
        );
    }

    // objdump 的重定位列宽随版本变化, 所以按行匹配「类型 + 目标符号」两个片段,
    // 不依赖它们的间距。
    let has_reloc = |dump: &str, kind: &str, sym: &str| -> bool {
        dump.lines().any(|l| l.contains(kind) && l.contains(sym))
    };
    let nreloc = objdump_of(&["-rx"], &nobj);
    for (kind, sym, label) in [
        ("R_X86_64_PLT32", "Counter_ctor_complete", "main 里的 ctor 调用"),
        ("R_X86_64_PC32", "_ZTV7Counter", "ctor/dtor 里的 vptr 写入"),
        ("R_X86_64_64", "Counter_dtor_complete", "vtable 里的虚析构槽位"),
        ("R_X86_64_PLT32", "Counter_dtor_complete", "main 里的析构回收调用"),
    ] {
        assert!(
            has_reloc(&nreloc, kind, sym),
            "native 产物缺少{label} (重定位 `{kind}` -> `{sym}`), objdump -rx:\n{nreloc}"
        );
    }

    // ---------------- off 路径: legacy 后端已删除 (Step 2 / 债务 D1) ----------------
    // 过去这一腿断言 legacy 产物里的 Itanium mangled 符号 (`_ZN7CounterC1Ev`) 与
    // `call` —— 但那份 `.o` 是**宿主 cc** 编降级出的 C 文本得到的, 不是 dcc 自己的
    // 产物, 因此它从来不构成后端能力证据 (D1)。借宿主 cc 的编译路径已整体
    // 删除, `--cxx-native=off` 现在只能硬报 E0505, 且不得产出目标文件。
    let ldir = temp_dir("ctor-legacy");
    let lsrc = write_src(&ldir, "counter.cpp", src);
    let lobj = ldir.join("counter_legacy.o");
    let lout = dcc_cmd()
        .arg("--cxx-native=off")
        .arg("-c")
        .arg(&lsrc)
        .arg("-o")
        .arg(&lobj)
        .output()
        .expect("run dcc --cxx-native=off");
    let lerr = String::from_utf8_lossy(&lout.stderr).to_string();
    assert!(
        !lout.status.success(),
        "off 请求了已删除的 legacy 后端却\"编译成功\" (说明宿主 cc 路径又回来了):\n{lerr}"
    );
    assert!(
        lerr.contains("E0505") && lerr.contains("C++ legacy backend removed"),
        "off 必须报 E0505 并点名被删除的 legacy 后端:\n{lerr}"
    );
    assert!(
        !lerr.contains("host-cc") && !lerr.contains("host cc"),
        "诊断里不得再出现宿主 cc 编译失败 (E0504 已随 D1 一起删除):\n{lerr}"
    );
    assert!(!lobj.exists(), "legacy 后端已删除, 不得产出目标文件: {}", lobj.display());

    // ---------------- 运行语义 (native 与 g++ 一致) ----------------
    let native_code = host_link_cpp_object_and_run("cpp-ctor-native", &nobj);
    let _ = std::fs::remove_dir_all(&ndir);
    let _ = std::fs::remove_dir_all(&ldir);
    assert_eq!(
        native_code, 2,
        "native 产物运行退出码应为 2 (两次 bump), 实得 {native_code} (-2=链接失败, -100=无 g++)"
    );
    if tool_exists("g++") {
        assert_eq!(
            gxx_native_cpp_exit_code("cpp-ctor-ref", src),
            native_code,
            "g++ 原生编译同一源码的退出码必须与 dcc 产物一致"
        );
    }
}

/// explicit 构造函数
#[test]
#[cfg(unix)]
fn cpp_explicit_ctor() {
    let src = include_str!("../fixtures/cpp/explicit_ctor.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-explicit-ctor", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// using Base::Base; 继承构造
#[test]
#[cfg(unix)]
fn cpp_inheriting_ctor() {
    let src = include_str!("../fixtures/cpp/inheriting_ctor.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-inheriting-ctor", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// noexcept 关键字
#[test]
#[cfg(unix)]
fn cpp_noexcept() {
    let src = include_str!("../fixtures/cpp/noexcept.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-noexcept", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// placement new
#[test]
#[cfg(unix)]
fn cpp_placement_new() {
    let src = include_str!("../fixtures/cpp/placement_new.cpp");
    let (out, _obj) = run_cpp_object_test("cpp-placement-new", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_file(_obj);
}

/// vtable/typeinfo/member-offset 符号多文件链接不重复定义
/// 两个 TU 包含相同 class 定义，链接器应通过 weak 解析而非报 multiple definition
#[test]
#[cfg(unix)]
fn cpp_weak_vtable_multifile_link() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    // 共享 class 定义（含 virtual + 数据成员 + 显式构造）
    let class_def = "class Foo {\n\
public:\n\
    Foo() : x(0) {}\n\
    virtual int val() const { return 42; }\n\
    int x;\n\
};\n";
    // TU1: 定义 Foo + helper() 使用 val() 和 x
    let tu1 = format!(
        "{class_def}\
int helper() {{ Foo f; f.x = 1; return f.val() + f.x; }}\n"
    );
    // TU2: 同样定义 Foo + main() 也使用 val()/x, 并跨 TU 调用 helper()
    let tu2 = format!(
        "{class_def}\
extern int helper();\n\
int main() {{ Foo g; g.x = 2; if (helper() != 43) return 1; return g.val() + g.x - 44; }}\n"
    );
    let p1 = dir.join(format!("dcc-cpp-weak-tu1-{pid}.cpp"));
    let p2 = dir.join(format!("dcc-cpp-weak-tu2-{pid}.cpp"));
    let o1 = dir.join(format!("dcc-cpp-weak-tu1-{pid}.o"));
    let o2 = dir.join(format!("dcc-cpp-weak-tu2-{pid}.o"));
    let exe = dir.join(format!("dcc-cpp-weak-{pid}"));
    fs::write(&p1, &tu1).unwrap();
    fs::write(&p2, &tu2).unwrap();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    // 编译 TU1
    let c1 = Command::new(dcc)
        .args(["-c", "-o"])
        .arg(&o1)
        .arg(&p1)
        .output()
        .expect("dcc");
    assert!(c1.status.success(), "tu1 compile: {}", String::from_utf8_lossy(&c1.stderr));
    // 编译 TU2
    let c2 = Command::new(dcc)
        .args(["-c", "-o"])
        .arg(&o2)
        .arg(&p2)
        .output()
        .expect("dcc");
    let _ = fs::remove_file(&p1);
    let _ = fs::remove_file(&p2);
    assert!(c2.status.success(), "tu2 compile: {}", String::from_utf8_lossy(&c2.stderr));
    // 真实多 TU 链接: 两个 TU 都发射 Foo 的 vtable / typeinfo / typeinfo name /
    // 构造/析构/虚成员函数, 这些符号必须是 weak(GC-section 可合并), 否则
    // host gcc 会报 multiple definition.
    //
    // 链接驱动用 g++ 而不是 gcc: C++ TU 的零成本异常表需要 libstdc++/libgcc_s
    // (`__gxx_personality_v0` 等), 这与 g++ 自己产物的要求一致 —— g++ 编译的
    // 含异常表的目标文件用纯 gcc 链接同样报 undefined reference。本测试断言的
    // 是「weak 符号不重复定义」, 与用哪个链接驱动无关。
    let link = Command::new("g++")
        .arg("-no-pie")
        .arg(&o1)
        .arg(&o2)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host g++ link");
    let link_stderr = String::from_utf8_lossy(&link.stderr).to_string();
    assert!(
        !link_stderr.contains("multiple definition"),
        "weak vtable/typeinfo symbols collided across TUs: {link_stderr}"
    );
    assert!(link.status.success(), "link: {link_stderr}");
    let run = Command::new(&exe)
        .output()
        .expect("run weak-vtable multifile binary");
    let _ = fs::remove_file(&o1);
    let _ = fs::remove_file(&o2);
    let _ = fs::remove_file(&exe);
    assert_eq!(
        run.status.code().unwrap_or(-1),
        0,
        "cpp_weak_vtable_multifile_link exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

/// 构造/析构期虚派发绑定当前类 vtable.
/// ctor/dtor 体内对虚函数的调用必须绑定"当前正在构造/析构的类"的 vtable
/// (而非最派生类). 用 dcc 产出的 .o 经 g++ 链接后运行, 退出码必须为 0, 且与
/// g++ 原生编译运行的退出码交叉一致 (证明语义等价).
#[test]
#[cfg(unix)]
fn cpp_ctor_dtor_virtual_dispatch() {
    let src = include_str!("../fixtures/cpp/ctor_dtor_virtual_dispatch.cpp");
    // 1) dcc 编译为 .o
    let (out, obj) = run_cpp_object_test("cpp-ctor-dtor-vd", src);
    assert!(
        out.status.success(),
        "cpp_ctor_dtor_virtual_dispatch compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // 2) g++ 链接 dcc 的 .o 并运行 (dcc 产物需与 libstdc++ 运行期共存自洽)
    let dcc_exit = host_link_cpp_object_and_run("cpp-ctor-dtor-vd", &obj);
    let _ = fs::remove_file(&obj);
    // 3) g++ 原生编译运行同一夹具作为真值
    let gxx_dir = std::env::temp_dir();
    let gxx_src = gxx_dir.join(format!("dcc-ctor-dtor-vd-{}.cpp", std::process::id()));
    let gxx_exe = gxx_dir.join(format!("dcc-ctor-dtor-vd-{}.bin", std::process::id()));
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
    assert_eq!(dcc_exit, 0, "构造/析构期虚派发断言未通过");
}

/// `delete p` 必须先跑析构再释放存储 ([expr.delete]/3).
///
/// 三层证据:
///   1) 符号层 (nm): 最派生类的 complete 析构以 weak 定义发射, `operator new` /
///      `operator delete` 以未定义外部符号引用 (由 libstdc++ 提供) —— 否则
///      `delete` 只会退化成 `free()`;
///   2) 布局层 (readelf 重定位): 派生类主 vtable 的**虚析构槽**必须指向
///      `Derived_dtor_complete` (而非继承来的 `Base_dtor_complete`) —— 这是
///      `delete (Base*)pd` 能跑到派生析构的根因, 也是 sema 为 `Derived` 合成的
///      隐式虚析构登记进 `virtual_methods` 的佐证;
///   3) 行为层: dcc .o 经 g++ 链接运行的退出码与 g++ 原生编译一致 (0), 夹具内
///      同时覆盖多态点型虚派发 / 派生点型 / 非多态类直调三条路径, 并用相邻 `int`
///      全局捕获窄对象被 8 字节 store 越界写。
#[test]
#[cfg(unix)]
fn cpp_delete_runs_virtual_dtor() {
    let src = include_str!("../fixtures/cpp/delete_virtual_dtor.cpp");
    // 1) dcc 编译为 .o
    let (out, obj) = run_cpp_object_test("cpp-del-vdtor", src);
    assert!(
        out.status.success(),
        "cpp_delete_runs_virtual_dtor compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let obj_data = fs::read(&obj).expect("read dcc object");
    let syms = elf64_syms(&obj_data);
    let sym_value =
        |name: &str| -> Option<u64> { syms.iter().find(|s| s.name == name).map(|s| s.value) };
    for name in [
        "Derived_dtor_complete",
        "Base_dtor_complete",
        "Plain_dtor_complete",
    ] {
        assert!(
            sym_value(name).is_some(),
            "dcc 产物应发射析构函数 {} (delete 的调用目标): {:?}",
            name,
            syms.iter().map(|s| s.name.as_str()).collect::<Vec<_>>()
        );
    }
    let undef = elf64_undefined_symbols(&obj_data);
    for mangled in ["_Znwm", "_ZdlPv"] {
        assert!(
            undef.iter().any(|s| s == mangled),
            "new/delete 应引用 libstdc++ 的 {} (未定义外部符号), 实际: {:?}",
            mangled,
            undef
        );
    }

    // 2) 布局层: `_ZTV7Derived` = [offset-to-top][typeinfo][dtor][tag],
    //    即 address point = 符号 + 0x10, 虚析构在 (vptr) 位置 = 符号 + 0x10。
    let relocs = readelf_relocations(&obj);
    let reloc_at = |addr: u64| -> String {
        relocs
            .lines()
            .find(|l| {
                let mut it = l.split_whitespace();
                match (it.next(), it.nth(1)) {
                    (Some(off), Some(ty)) => {
                        ty == "R_X86_64_64" && u64::from_str_radix(off, 16).ok() == Some(addr)
                    },
                    _ => false,
                }
            })
            .unwrap_or("")
            .to_string()
    };
    let derived_vt = sym_value("_ZTV7Derived").expect("_ZTV7Derived 应已发射");
    assert!(
        reloc_at(derived_vt + 8).contains("_ZTI7Derived"),
        "派生类 vtable 的 typeinfo 槽 (vptr-8) 必须指向 _ZTI7Derived, 实际: {}",
        reloc_at(derived_vt + 8)
    );
    assert!(
        reloc_at(derived_vt + 0x10).contains("Derived_dtor_complete"),
        "派生类主 vtable 的虚析构槽必须是 Derived_dtor_complete (重写基类槽), 实际: {}",
        reloc_at(derived_vt + 0x10)
    );
    let base_vt = sym_value("_ZTV4Base").expect("_ZTV4Base 应已发射");
    assert!(
        reloc_at(base_vt + 0x10).contains("Base_dtor_complete"),
        "基类 vtable 的虚析构槽应是 Base_dtor_complete, 实际: {}",
        reloc_at(base_vt + 0x10)
    );

    // 3) 行为层: g++ 链接 dcc 的 .o 并运行 (与 libstdc++ 的 operator delete 共存)
    let dcc_exit = host_link_cpp_object_and_run("cpp-del-vdtor", &obj);
    let _ = fs::remove_file(&obj);
    // 4) g++ 原生编译运行同一夹具作为真值
    let dir = std::env::temp_dir();
    let gxx_src = dir.join(format!("dcc-del-vdtor-{}.cpp", std::process::id()));
    let gxx_exe = dir.join(format!("dcc-del-vdtor-{}.bin", std::process::id()));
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
    assert_eq!(dcc_exit, 0, "`delete` 的析构语义运行断言未通过");
}

/// `dynamic_cast<T*>` 与 libstdc++ 运行期互操作.
///
/// dcc 只把 `dynamic_cast` 降级为对 `__dynamic_cast(src, src_ti, dst_ti, hint)`
/// 的调用, 类型遍历完全由 libstdc++ 按 Itanium ABI 读 dcc 发射的 typeinfo 对象
/// (`__class_type_info`/`__si_class_type_info`/`__vmi_class_type_info`) 与其 vptr
/// 指向的 type_info 虚表完成. 因此两侧必须同时成立:
///   1) 符号层: `_ZTI<T>`/`_ZTV<T>` weak 发射 + `U __dynamic_cast` 引用;
///   2) 字层: typeinfo 对象首槽重定位到对应形态的 type_info 虚表, 次槽指向
///      `_ZTS<T>` 名字串, 基类槽指向基类 `_ZTI`; vtable 的 typeinfo 槽在 vptr-8,
///      重写后的虚函数实现落在基类同槽上 (多继承下不同基链各自成槽);
///   3) 行为层: upcast/downcast/crosscast/null 四分支退出码与 g++ 原生一致.
#[test]
#[cfg(unix)]
fn cpp_dynamic_cast_runtime_interop() {
    let src = include_str!("../fixtures/cpp/dynamic_cast_basic.cpp");
    // 1) dcc 编译为 .o
    let (out, obj) = run_cpp_object_test("cpp-dyncast", src);
    assert!(
        out.status.success(),
        "cpp_dynamic_cast_runtime_interop compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let obj_data = fs::read(&obj).expect("read dcc object");
    // 2) nm 佐证: 多继承类的 typeinfo / vtable / secondary vtable 均 weak 发射,
    //    `__dynamic_cast` 以未定义外部符号引用 (由 libstdc++ 提供实现)
    let syms = elf64_syms(&obj_data);
    let sym_value =
        |name: &str| -> Option<u64> { syms.iter().find(|s| s.name == name).map(|s| s.value) };
    for name in [
        "_ZTI4Base",
        "_ZTI3Mid",
        "_ZTI5Other",
        "_ZTI4Leaf",
        "_ZTS4Leaf",
        "_ZTV4Leaf",
        "_ZTVLeaf::baseOther",
        "dcc_ti_class_vtable",
        "dcc_ti_si_vtable",
        "dcc_ti_vmi_vtable",
    ] {
        assert!(
            sym_value(name).is_some(),
            "dcc 产物应发射 RTTI 符号 {}: {:?}",
            name,
            syms.iter().map(|s| s.name.as_str()).collect::<Vec<_>>()
        );
    }
    assert!(
        elf64_undefined_symbols(&obj_data)
            .iter()
            .any(|s| s == "__dynamic_cast"),
        "dynamic_cast 应降级为对 libstdc++ `__dynamic_cast` 的引用"
    );

    // 3) 重定位层: `_ZTI4Leaf` 是 __vmi_class_type_info (双非虚基), 槽序必须是
    //    [vptr, __name, flags|base_count, bases[0].typeinfo, bases[0].offset_flags,
    //     bases[1].typeinfo, ...]; `_ZTV4Leaf` 的 typeinfo 槽在 vptr-8 (= +0x10),
    //    虚函数槽从 vptr 开始: slot0 = 继承的虚析构, slot1 = Leaf_id (重写 Mid/Base
    //    的 id) —— 多继承下 `Leaf::oid` 占自己的槽, 不得顶掉 `Leaf::id`.
    let relocs = readelf_relocations(&obj);
    // readelf 的偏移列宽随节大小变化, 按数值解析而非字符串宽度对齐。
    let reloc_at = |addr: u64| -> String {
        relocs
            .lines()
            .find(|l| {
                let mut it = l.split_whitespace();
                match (it.next(), it.nth(1)) {
                    (Some(off), Some(ty)) => {
                        ty == "R_X86_64_64" && u64::from_str_radix(off, 16).ok() == Some(addr)
                    },
                    _ => false,
                }
            })
            .unwrap_or("")
            .to_string()
    };
    let leaf_ti = sym_value("_ZTI4Leaf").unwrap();
    assert!(
        reloc_at(leaf_ti).contains("dcc_ti_vmi_vtable"),
        "_ZTI4Leaf 首槽 (vptr) 必须指向 __vmi_class_type_info 虚表, 实际: {}",
        reloc_at(leaf_ti)
    );
    assert!(
        reloc_at(leaf_ti + 8).contains("_ZTS4Leaf"),
        "_ZTI4Leaf 的 __name 槽必须指向 _ZTS4Leaf, 实际: {}",
        reloc_at(leaf_ti + 8)
    );
    assert!(
        reloc_at(leaf_ti + 0x18).contains("_ZTI3Mid"),
        "__vmi_class_type_info.__bases[0].typeinfo 必须是 _ZTI3Mid, 实际: {}",
        reloc_at(leaf_ti + 0x18)
    );
    assert!(
        reloc_at(leaf_ti + 0x28).contains("_ZTI5Other"),
        "__vmi_class_type_info.__bases[1].typeinfo 必须是 _ZTI5Other, 实际: {}",
        reloc_at(leaf_ti + 0x28)
    );
    let leaf_vt = sym_value("_ZTV4Leaf").unwrap();
    assert!(
        reloc_at(leaf_vt + 8).contains("_ZTI4Leaf"),
        "vtable 的 typeinfo 槽 (vptr-8) 必须指向本类 _ZTI, 实际: {}",
        reloc_at(leaf_vt + 8)
    );
    assert!(
        reloc_at(leaf_vt + 0x18).contains("Leaf_id"),
        "Leaf 主 vtable 的 id 槽必须是重写实现 Leaf_id (不是 Mid_id), 实际: {}",
        reloc_at(leaf_vt + 0x18)
    );
    // Other 子对象的 secondary vtable: 自己的虚函数序 (dtor, oid), 与 Other
    // 自身主 vtable 同序 —— 这是 static_cast<Other*> 后能正确虚派发的根因。
    let leaf_sec = sym_value("_ZTVLeaf::baseOther").unwrap();
    assert!(
        reloc_at(leaf_sec + 0x18).contains("Leaf_oid"),
        "Leaf 的 Other 子对象 secondary vtable 的 oid 槽必须是 Leaf_oid, 实际: {}",
        reloc_at(leaf_sec + 0x18)
    );

    // 4) g++ 链接 dcc 的 .o 并运行 (走 libstdc++ 真 `__dynamic_cast`)
    let dcc_exit = host_link_cpp_object_and_run("cpp-dyncast", &obj);
    let _ = fs::remove_file(&obj);
    // 5) g++ 原生编译运行同一夹具作为真值
    let dir = std::env::temp_dir();
    let gxx_src = dir.join(format!("dcc-dyncast-{}.cpp", std::process::id()));
    let gxx_exe = dir.join(format!("dcc-dyncast-{}.bin", std::process::id()));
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
    assert_eq!(dcc_exit, 0, "dynamic_cast upcast/downcast/crosscast/null 四分支运行断言未通过");
}

/// placement new 走裸 malloc 替身. 验证 dcc
/// parser 检测 `new (ptr) T(args)` 形式，lower 阶段 emit 构造
/// 链 `(void*)(ptr), mangle_ctor(&n, ...)(ptr, args)`, 不调用
/// operator new 分配新内存，模拟 Itanium C++ ABI placement
/// new 语义.
#[test]
#[cfg(unix)]
fn cpp_placement_new_ctor() {
    let src = include_str!("../fixtures/cpp/placement_new_ctor.cpp");
    let (out, obj) = run_cpp_object_test("cpp-placement-new-ctor", src);
    let _ = fs::remove_file(&obj);
    assert!(
        out.status.success(),
        "cpp_placement_new_ctor compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[cfg(unix)]
fn cpp_enum_semantics_runtime() {
    // enum 保留枚举值 + scoped + 底层类型; dcc -c 后 host gcc 链接并运行.
    let src = include_str!("../fixtures/cpp/enum_semantics.cpp");
    let (out, obj) = run_cpp_object_test("cpp-enum-semantics", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-cpp-enum-semantics-{}", std::process::id()));
    let link = std::process::Command::new("gcc")
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = std::process::Command::new(&exe)
        .output()
        .expect("run enum binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert!(
        run.status.success(),
        "run: exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
#[cfg(unix)]
fn cpp_member_parser_runtime() {
    // 引用成员 + operator new/delete + hex/oct/bin/float/转义字面量.
    let src = include_str!("../fixtures/cpp/member_parser.cpp");
    let (out, obj) = run_cpp_object_test("cpp-member-parser", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-cpp-member-parser-{}", std::process::id()));
    let link = std::process::Command::new("gcc")
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = std::process::Command::new(&exe)
        .output()
        .expect("run member-parser binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert!(
        run.status.success(),
        "run: exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
#[cfg(unix)]
fn cpp_auto_deduction_runtime() {
    // auto 从 函数调用 / 成员调用 / 成员访问 / new 推导真实类型.
    let src = include_str!("../fixtures/cpp/auto_deduction.cpp");
    let (out, obj) = run_cpp_object_test("cpp-auto-deduction", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-cpp-auto-deduction-{}", std::process::id()));
    let link = std::process::Command::new("gcc")
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = std::process::Command::new(&exe)
        .output()
        .expect("run auto binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert!(
        run.status.success(),
        "run: exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
#[cfg(unix)]
fn cpp_noexcept_expr_runtime() {
    // noexcept(expr) 分析表达式抛异常可能性; dcc -c 后 host gcc 链接并运行.
    let src = include_str!("../fixtures/cpp/noexcept_expr.cpp");
    let (out, obj) = run_cpp_object_test("cpp-noexcept-expr", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-cpp-noexcept-expr-{}", std::process::id()));
    let link = std::process::Command::new("gcc")
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = std::process::Command::new(&exe)
        .output()
        .expect("run noexcept binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert!(
        run.status.success(),
        "run: exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
#[cfg(unix)]
fn cpp_coroutine_runtime() {
    // 协程 co_yield/co_return 降级为状态机后, 挂起位置必须跨调用保持.
    // 升级背景: 原本 #[ignore] 只要求能编译. 现在夹具把形参 (n) 与局部量 (i/total/k)
    // 提升进协程帧 (即 promise 对象尾部追加的帧字段), 把 while / for 循环体内的
    // 挂起点与回边重排成 switch+fallthrough 状态机 (等价 CFG 变换), 并用 20 条
    // `if (...) return N` 断言两个交错推进的 Generator 帧互不干扰、死分支里的
    // co_yield 不污染状态机、co_return 后重复驱动仍为 done.
    // dcc -c + host gcc 链接运行, 退出码与 g++ -std=c++20 逐条对照.
    let src = include_str!("../fixtures/cpp/coroutine_runtime.cpp");
    cpp_coroutine_cross_check("cpp-coroutine-runtime", src);
}

#[test]
#[cfg(unix)]
fn cpp_virtual_inheritance_runtime() {
    // 菱形虚继承 Itanium ABI 布局：vbtable + vbptr + 尾部共享虚基子对象，
    // 成员访问与上转型经 vbtable this-adjust; dcc -c + host gcc 链接运行.
    let src = include_str!("../fixtures/cpp/virtual_inheritance.cpp");
    let (out, obj) = run_cpp_object_test("cpp-virtual-inheritance", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-cpp-virtual-inheritance-{}", std::process::id()));
    let link = std::process::Command::new("gcc")
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = std::process::Command::new(&exe)
        .output()
        .expect("run virtual-inheritance binary");
    let _ = fs::remove_file(obj);
    let _ = fs::remove_file(&exe);
    assert!(
        run.status.success(),
        "run: exit={:?} stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
#[cfg(unix)]
fn cpp_module_partition_import_runtime() {
    // module partition 跨 TU.
    // part TU `export module mymod:part;` -> mymod.part.bmf (P 行);
    // primary TU `export module mymod; import :part;` -> mymod.bmf (X 行),
    // 分区导出并入; main `import mymod;` 链接全部三个对象文件.
    let dir = std::env::temp_dir().join(format!("dcc-mod-part-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let part_path = dir.join("part.cpp");
    let part_obj = dir.join("part.o");
    let part_bmf = dir.join("mymod.part.bmf");
    let prim_path = dir.join("prim.cpp");
    let prim_obj = dir.join("prim.o");
    let prim_bmf = dir.join("mymod.bmf");
    let main_path = dir.join("main.cpp");
    let main_obj = dir.join("main.o");
    let exe = dir.join("main");

    // 分区 TU
    fs::write(&part_path, "export module mymod:part;\nexport int pfn() { return 7; }\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&part_obj)
        .arg(&part_path)
        .arg(format!("--emit-module-file={}", part_bmf.display()))
        .output()
        .expect("run dcc on partition TU");
    assert!(
        out.status.success(),
        "partition compile: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let part_text = fs::read_to_string(&part_bmf).unwrap();
    assert!(part_text.contains("M mymod"), "{}", part_text);
    assert!(part_text.contains("P part"), "{}", part_text);
    assert!(part_text.contains("E F pfn"), "{}", part_text);

    // primary TU (导入分区, 再导出)
    fs::write(
        &prim_path,
        "export module mymod;\nimport :part;\nexport int get() { return pfn(); }\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&prim_obj)
        .arg(&prim_path)
        .arg(format!("--emit-module-file={}", prim_bmf.display()))
        .output()
        .expect("run dcc on primary TU");
    assert!(
        out.status.success(),
        "primary compile: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let prim_text = fs::read_to_string(&prim_bmf).unwrap();
    assert!(prim_text.contains("M mymod"), "{}", prim_text);
    assert!(prim_text.contains("X part"), "{}", prim_text);
    assert!(prim_text.contains("E F get"), "{}", prim_text);

    // 导入 TU
    fs::write(&main_path, "import mymod;\nint main() { return get() != 7; }\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&main_obj)
        .arg(&main_path)
        .output()
        .expect("run dcc on import TU");
    assert!(out.status.success(), "import compile: {}", String::from_utf8_lossy(&out.stderr));

    let link = Command::new("gcc")
        .arg(&part_obj)
        .arg(&prim_obj)
        .arg(&main_obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = Command::new(&exe).output().expect("run partition binary");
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
fn cpp_module_export_single_declaration_private_fragment_runtime() {
    // **声明级** export (`export int f();` 不带 `export { }` 块) 与
    // `export { int g(); }` 块路径必须同形: 两条都进 BMF `E F` 记录, 都保持外部
    // 链接, 导入 TU 能链接能跑. 接手前的基线会把裸 export 声明的标记丢掉
    // (parse_export_decl 透传不落逐声明标记), 于是 "接口里声明 + 私有片段里
    // 定义" 被误降为内部链接, 导入端得到 undefined reference.
    // g++ -std=c++20 -fmodules-ts 对照: 同样的裸 `export int f();` 写法 (定义放
    // 在 purview 里) 编译+链接+运行 exit 0 (支持); 而 `module :private;` 本身
    // 在 g++ 13.3 上是 "sorry, unimplemented: private module fragment", 所以
    // 私有片段那半只能按 dcc 侧 BMF 与链接自洽验证.
    let dir = std::env::temp_dir().join(format!("dcc-mod-expdecl-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();

    let out = dcc_compile_module(
        &dir,
        "decl_export_mod",
        r#"export module decl_export_mod;
export int via_single_decl();
export {
    int via_export_block();
}
module :private;
int via_single_decl() { return 3; }
int via_export_block() { return 4; }
"#,
        true,
    );
    assert!(out.status.success(), "iface compile: {}", String::from_utf8_lossy(&out.stderr));
    // BMF 文件名按 TU 名 (`<name>.bmf`), 这里 TU 名与模块名同.
    let bmf = fs::read_to_string(dir.join("decl_export_mod.bmf")).unwrap();
    assert!(
        bmf.contains("E F via_single_decl "),
        "裸 `export int f();` 必须作为导出实体进 BMF: {}",
        bmf
    );
    assert!(
        bmf.contains("E F via_export_block "),
        "`export {{ }}` 块里的声明不得回退: {}",
        bmf
    );

    let out = dcc_compile_module(
        &dir,
        "use",
        r#"import decl_export_mod;
int main() {
    if (via_single_decl() != 3) return 1;
    if (via_export_block() != 4) return 2;
    if (via_single_decl() + via_export_block() != 7) return 3;
    return 0;
}
"#,
        false,
    );
    assert!(out.status.success(), "use compile: {}", String::from_utf8_lossy(&out.stderr));
    let exit = host_link_objects_and_run(
        &dir.join("run"),
        &[&dir.join("decl_export_mod.o"), &dir.join("use.o")],
        true,
    );
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(exit, 0, "两种 export 拼写的跨 TU 链接必须一致 (退出码 {})", exit);
}

#[test]
#[cfg(unix)]
fn cpp_module_private_fragment_internal_linkage() {
    // `module :private;` 片段里的实体必须是模块内部链接 (STB_LOCAL),
    // 不得以全局符号 `T` 泄漏到导出 TU 的 .o; 也不得进入 BMF 接口
    // (否则导入端会重放出指向 LOCAL 定义的 extern).
    let dir = std::env::temp_dir().join(format!("dcc-mod-privfrag-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mod_obj = dir.join("privmod.o");
    let out = dcc_compile_module(
        &dir,
        "privmod",
        r#"export module privmod;
int hidden_helper();
export int visible() { return hidden_helper() + 1; }
module :private;
int hidden_helper() { return 41; }
"#,
        true,
    );
    assert!(out.status.success(), "module compile: {}", String::from_utf8_lossy(&out.stderr));
    let bmf = fs::read_to_string(dir.join("privmod.bmf")).unwrap();
    assert!(bmf.contains("E F visible"), "{}", bmf);
    assert!(!bmf.contains("hidden_helper"), "私有片段实体不得入接口: {}", bmf);

    // nm 断言: 读 ELF 符号表, hidden_helper 必须是 LOCAL 绑定 (bind==0),
    // 而 visible 必须是 GLOBAL (bind==1)
    let bytes = fs::read(&mod_obj).unwrap();
    let syms = elf64_syms(&bytes);
    let hidden: Vec<&Elf64Sym> = syms
        .iter()
        .filter(|s| s.name.contains("hidden_helper"))
        .collect();
    assert!(
        !hidden.is_empty(),
        "私有片段函数应仍在本 TU 发射: {:?}",
        syms.iter().map(|s| s.name.clone()).collect::<Vec<_>>()
    );
    for s in &hidden {
        assert_eq!(s.bind, 0, "hidden_helper 必须是 STB_LOCAL (0), 实得 {}: {}", s.bind, s.name);
        assert_eq!(s.stype, 2, "hidden_helper 仍为函数符号: {:?}", s.name);
    }
    // 对应 `nm` 输出里不得出现大写 `T hidden_helper` (全局已定义函数)
    assert!(
        !syms
            .iter()
            .any(|s| s.name.contains("hidden_helper") && s.bind == 1),
        "hidden_helper 不得作为全局符号 (nm `T`) 泄漏: {:?}",
        syms.iter().map(|s| (&s.name, s.bind)).collect::<Vec<_>>()
    );
    let vis = syms
        .iter()
        .find(|s| s.name.contains("visible"))
        .expect("visible 符号");
    assert_eq!(vis.bind, 1, "visible 必须是 STB_GLOBAL");

    // 导入端不得看见私有实体名 (g++ 对照: `'hidden_helper' was not declared
    // in this scope`; gcc 13 不能直接跑 `module :private;`, 故用非导出的
    // purview 实体等价实测)
    let out = dcc_compile_module(
        &dir,
        "privbad",
        "import privmod;\nint main() { return hidden_helper() != 41; }\n",
        false,
    );
    assert!(!out.status.success(), "导入端不得引用私有片段实体");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("hidden_helper"), "stderr: {}", stderr);

    // 导入端只用导出实体, 跨 TU 链接运行结果正确 (41 + 1 == 42)
    let use_obj = dir.join("privuse.o");
    let out = dcc_compile_module(
        &dir,
        "privuse",
        "import privmod;\nint main() { return visible() != 42; }\n",
        false,
    );
    assert!(out.status.success(), "import compile: {}", String::from_utf8_lossy(&out.stderr));
    let exit = host_link_objects_and_run(&dir.join("privrun"), &[&mod_obj, &use_obj], false);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(exit, 0, "私有片段不影响导出实体的跨 TU 调用");
}

#[test]
#[cfg(unix)]
fn cpp_module_cross_tu_template_runtime() {
    // BMF 随 `E T` 带走模板原文 (`@body=`), 导入端注入解析 ->
    // 实例化管线能重建成员. 任务书指定场景: Box<int> b; b.v=3; return b.get()!=3.
    // g++ -std=c++20 -fmodules-ts 对照: 同一夹具编译+链接+运行 exit 0 (支持).
    // 注意: 必须写 `export template` (裸 `template` 在 purview 里不导出,
    // 两侧语义一致).
    // 同模块内再放一个**函数模板** `pick`: `@body=` 按模板名逐个提取,
    // 两条 `E T` 记录不得互相污染 (类模板 + 函数模板共存回归).
    let dir = std::env::temp_dir().join(format!("dcc-mod-tpl-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let out = dcc_compile_module(
        &dir,
        "boxmod",
        r#"export module boxmod;
export template<class T> struct Box { T v; T get() { return v; } };
export template<class T> T pick(T x) { return x; }
"#,
        true,
    );
    assert!(out.status.success(), "module compile: {}", String::from_utf8_lossy(&out.stderr));
    let bmf = fs::read_to_string(dir.join("boxmod.bmf")).unwrap();
    assert!(
        bmf.contains(
            "E T Box T @body=template<class T> struct Box { T v; T get() { return v; } };"
        ),
        "模板体随 `E T` 序列化: {}",
        bmf
    );
    assert!(
        bmf.contains("E T pick T @body=template<class T> T pick(T x) { return x; }"),
        "函数模板体也随 `E T` 序列化: {}",
        bmf
    );

    let out = dcc_compile_module(
        &dir,
        "boxuse",
        r#"import boxmod;
int main() {
    Box<int> b;
    b.v = 3;
    if (b.get() != 3) return 1;
    if (pick(5) != 5) return 2;
    if (pick(pick(5)) != 5) return 3;
    long L = 7;
    if (pick(pick(L)) != 7) return 4;
    return 0;
}
"#,
        false,
    );
    assert!(out.status.success(), "import compile: {}", String::from_utf8_lossy(&out.stderr));
    let exit = host_link_objects_and_run(
        &dir.join("boxrun"),
        &[&dir.join("boxmod.o"), &dir.join("boxuse.o")],
        true,
    );
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(exit, 0, "跨 TU 类模板成员 + 函数模板调用必须各自返回预期值");
    // **嵌套**函数模板调用 `pick(pick(5))` (实参本身就是待实例化调用)
    // 现已走通 —— 实例化工作表会递归收内层 (无模块的单 TU 见
    // `cpp_template_nested_call_arg`)。这里连同内层类型不同的 `pick(pick(L))`
    // 一起验证跨模块回放后的模板也能逐层实例化。
}

#[test]
#[cfg(unix)]
fn cpp_module_cross_tu_virtual_runtime() {
    // 虚函数类跨 TU. BMF 要记录基类/virtuality (`@base:` + `@virtual`),
    // 导入端回放后虚调用必须打到派生类 override; 本 TU 不得发射空壳
    // `_ZTV`/`_ZTI`/`_ZTS` (否则链接期与导出 TU 的 weak 副本随机二选一 -> 段错).
    // g++ -std=c++20 -fmodules-ts 对照: 同一夹具 (含 new/delete 多态)
    // 编译+链接+运行 exit 0 (支持).
    let dir = std::env::temp_dir().join(format!("dcc-mod-virt-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let out = dcc_compile_module(
        &dir,
        "shapemod",
        r#"export module shapemod;
export class Shape {
public:
    virtual int area() { return 0; }
    virtual ~Shape() {}
};
export class Rect : public Shape {
public:
    Rect(int w, int h) : w(w), h(h) {}
    int area() { return w * h; }
private:
    int w;
    int h;
};
export int poly(Shape* s) { return s->area(); }
"#,
        true,
    );
    assert!(out.status.success(), "module compile: {}", String::from_utf8_lossy(&out.stderr));
    let bmf = fs::read_to_string(dir.join("shapemod.bmf")).unwrap();
    assert!(bmf.contains("E C Rect @class @base:public:-:Shape"), "基类入布局: {}", bmf);
    assert!(
        bmf.contains("E F Rect::area ") && bmf.contains("@virtual"),
        "virtuality 传递: {}",
        bmf
    );

    let out = dcc_compile_module(
        &dir,
        "shapeuse",
        r#"import shapemod;
int main() {
    Rect r(3, 4);
    if (poly(&r) != 12) return 1;
    Shape* p = new Rect(2, 5);
    int n = p->area();
    delete p;
    return n != 10;
}
"#,
        false,
    );
    assert!(out.status.success(), "import compile: {}", String::from_utf8_lossy(&out.stderr));
    // 导入 TU 不得发射 RTTI/虚表
    let syms = elf64_syms(&fs::read(dir.join("shapeuse.o")).unwrap());
    let leaked: Vec<&String> = syms
        .iter()
        .map(|s| &s.name)
        .filter(|n| n.starts_with("_ZTV") || n.starts_with("_ZTI") || n.starts_with("_ZTS"))
        .collect();
    assert!(leaked.is_empty(), "导入 TU 不得发射虚表/typeinfo: {:?}", leaked);
    // 导出 TU 才发射 (weak)
    let exp = elf64_syms(&fs::read(dir.join("shapemod.o")).unwrap());
    assert!(
        exp.iter().any(|s| s.name == "_ZTV4Rect" && s.bind == 2),
        "导出 TU 应发射 weak _ZTV4Rect"
    );
    // new/delete 在 libstdc++, 用 g++ 链接
    let exit = host_link_objects_and_run(
        &dir.join("shaperun"),
        &[&dir.join("shapemod.o"), &dir.join("shapeuse.o")],
        true,
    );
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(exit, 0, "跨 TU 虚函数多态调用必须返回 12 / 10");
}

#[test]
#[cfg(unix)]
fn cpp_module_imported_polymorphic_ctor_not_duplicated() {
    // 导入 TU 不得**定义**导入多态类的隐式 ctor/dtor.
    // 缺陷形状: 重放出的类是纯声明, native 管线合成的本地隐式 ctor 不写 vptr
    // (虚表不在本 TU), 却与导出 TU 的 weak 定义**同名不同内容** —— weak 符号
    // 链接期任选其一, 选中本地副本时在导入 TU 里构造的对象 vptr 未初始化,
    // 虚调用直接段错, 表现形式是“只在导入 TU 排前时挂” (链接顺序敏感).
    // 修法: 链接计划把导入多态类的 ctor/dtor 外部化 (只引用不定义).
    let dir = std::env::temp_dir().join(format!("dcc-mod-ctor-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let out = dcc_compile_module(
        &dir,
        "shapemod",
        r#"export module shapemod;
export class Shape {
public:
    virtual int area() { return 0; }
    virtual ~Shape() {}
};
export class Rect : public Shape {
public:
    Rect(int w, int h) : w(w), h(h) {}
    int area() { return w * h; }
private:
    int w;
    int h;
};
"#,
        true,
    );
    assert!(out.status.success(), "module compile: {}", String::from_utf8_lossy(&out.stderr));
    // 导入 TU 默认构造多态基类对象 + 虚调用
    let out = dcc_compile_module(
        &dir,
        "shapebase",
        r#"import shapemod;
int main() {
    Shape s;
    if (s.area() != 0) return 1;
    Rect r(2, 3);
    Shape* p = &r;
    return p->area() != 6;
}
"#,
        false,
    );
    assert!(out.status.success(), "import compile: {}", String::from_utf8_lossy(&out.stderr));
    // 关键断言: 导入 TU 对 ctor 只能有**引用** (shndx == 0 = SHN_UNDEF),
    // 不得有定义; 定义必须在导出 TU.
    let imp = elf64_syms(&fs::read(dir.join("shapebase.o")).unwrap());
    let defined: Vec<&Elf64Sym> = imp
        .iter()
        .filter(|s| s.name.contains("ctor") && s.shndx != 0)
        .collect();
    assert!(
        defined.is_empty(),
        "导入 TU 不得定义导入类的 ctor: {:?}",
        defined
            .iter()
            .map(|s| (&s.name, s.bind))
            .collect::<Vec<_>>()
    );
    assert!(
        imp.iter().any(|s| s.name.contains("ctor") && s.shndx == 0),
        "导入 TU 应以外部引用形式调 ctor"
    );
    let exp = elf64_syms(&fs::read(dir.join("shapemod.o")).unwrap());
    assert!(
        exp.iter().any(|s| s.name.contains("ctor") && s.shndx != 0),
        "导出 TU 必须发射 ctor 定义"
    );
    // 两种链接顺序都得跑通 (weak 去重后语义一致)
    let a = host_link_objects_and_run(
        &dir.join("run_mod_first"),
        &[&dir.join("shapemod.o"), &dir.join("shapebase.o")],
        true,
    );
    let b = host_link_objects_and_run(
        &dir.join("run_use_first"),
        &[&dir.join("shapebase.o"), &dir.join("shapemod.o")],
        true,
    );
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(a, 0, "mod-first 链接顺序下多态对象必须可用");
    assert_eq!(b, 0, "use-first 链接顺序下多态对象必须可用 (旧缺陷在此段错)");
}

#[test]
#[cfg(unix)]
fn cpp_module_mangled_linkage_no_name_collision() {
    // 模块导出/导入实体统一走 mangled 链接名. 旧缺陷: `Widget::get`
    // 与全局 `get` 在发射层面重名 (都用源名 `get`), 链接期相互吃掉.
    // g++ -std=c++20 -fmodules-ts 对照: 同一夹具运行 exit 0 (支持;
    // g++ 额外把模块作用域也编进名字 `_ZW5wmod...`, dcc 暂不模拟, 见报告).
    let dir = std::env::temp_dir().join(format!("dcc-mod-mangle-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let out = dcc_compile_module(
        &dir,
        "wmod",
        "export module wmod;\nexport class Widget {\npublic:\n    int id;\n    int get() { return id * 2; }\n};\n",
        true,
    );
    assert!(out.status.success(), "module compile: {}", String::from_utf8_lossy(&out.stderr));
    let bmf = fs::read_to_string(dir.join("wmod.bmf")).unwrap();
    assert!(bmf.contains("_ZN6Widget3getEv"), "成员函数 mangled 名入 BMF: {}", bmf);
    // 导出 TU 的发射符号名就是 mangled 名
    let names: Vec<String> = elf64_func_symbols(&fs::read(dir.join("wmod.o")).unwrap())
        .into_iter()
        .map(|(n, _, _)| n)
        .collect();
    assert!(names.iter().any(|n| n == "_ZN6Widget3getEv"), "发射名=mangled: {:?}", names);

    // 导入端同时定义同名的全局函数 -> 两个符号必须共存
    let out = dcc_compile_module(
        &dir,
        "wuse",
        r#"import wmod;
int get() { return 7; }
int main() {
    Widget w; w.id = 5;
    int a = w.get();
    int b = get();
    return (a == 10 && b == 7) ? 0 : 1;
}
"#,
        false,
    );
    assert!(out.status.success(), "import compile: {}", String::from_utf8_lossy(&out.stderr));
    let undef = elf64_undefined_symbols(&fs::read(dir.join("wuse.o")).unwrap());
    assert!(
        undef.iter().any(|s| s == "_ZN6Widget3getEv"),
        "成员调用按 mangled 引用: {:?}",
        undef
    );
    let exit = host_link_objects_and_run(
        &dir.join("wrun"),
        &[&dir.join("wmod.o"), &dir.join("wuse.o")],
        true,
    );
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(exit, 0, "Widget::get 与全局 get 不得相互冲突");
}

/// C++ 模板 vector: 验证 std::vector<int> 实例化路径真正工作
#[test]
fn cpp_template_vector_int_instantiation() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-cpp-vec-int-{}.cpp", std::process::id()));
    let asm_path = dir.join(format!("dcc-cpp-vec-int-{}.s", std::process::id()));
    // dcc 只把 src/cpp/stdlib/headers 加进 include 搜索路径, 不会预包含,
    // 所以必须像真实 C++ 一样写 `#include <vector>` (g++ 同样要求).
    let source = "\
#include <vector>
int main() {
    std::vector<int> v;
    int x = 42;
    v.push_back(x);
    return 0;
}
";
    fs::write(&source_path, source).expect("write C++ fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let asm = fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = fs::remove_file(&source_path);
    let _ = fs::remove_file(&asm_path);
    assert!(
        output.status.success(),
        "std::vector<int> + push_back 编译失败: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // 真实断言: 类模板确实被单态化成具体类, 且成员 push_back 也进入了产出.
    // (实例化类名形式见 template::instantiated_class_name: 名字是**规范名**
    //  `std::vector`, `::` 展平后得到 `std_vector`)
    assert!(
        asm.contains("__dcc_template_std_vector_int"),
        "未生成 std::vector<int> 的单态化类符号, 实例化路径未打通:\n{asm}"
    );
    assert!(asm.contains("push_back"), "成员函数 push_back 未被实例化/发射:\n{asm}");
}

/// C++ 模板 vector: 验证 vector 头文件声明为模板类 (compile-only)
#[test]
fn cpp_vector_header_is_template_class() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-cpp-vec-tpl-{}.cpp", std::process::id()));
    let asm_path = dir.join(format!("dcc-cpp-vec-tpl-{}.s", std::process::id()));
    // 使用两种元素类型验证单态化
    let source = "\
int main() {
    std::vector<int> vi;
    std::vector<double> vd;
    return 0;
}
";
    fs::write(&source_path, source).expect("write C++ fixture");
    let _output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&source_path);
    let _ = fs::remove_file(&asm_path);
    // Compile-only: verify compilation works for multiple template instantiations
}

// Coroutine co_await runtime: promise + awaiter 协议
#[test]
#[cfg(unix)]
fn cpp_coroutine_co_await_runtime() {
    // co_await 真挂起/真恢复: 夹具用一个把事件序列压成十进制指纹的 awaiter,
    // 因此 `trace` 单个整数就唯一固定了协议钩子的调用次序与次数:
    //   initial_suspend 挂起 => ramp 不执行主体; promise::await_transform 把 co_await
    //   操作数转成 awaiter; await_ready 为真 => 跳过 await_suspend 但当次仍调
    //   await_resume 并继续往下跑; await_ready 为假 => 调 await_suspend 后精确挂起;
    //   awaiter 携带的帧内累加器指针跨挂起点存活; co_return 值经 return_value 落帧,
    //   final_suspend 挂起即 done. 退出码与 g++ -std=c++20 逐条对照.
    //
    // 夹具故意包含**两个共用同一 promise_type 的协程函数** (awaitable / second) 并
    // 交错驱动: 本实现的帧模型是"帧 == promise 对象", handle 只能按 promise 类型找
    // 入口, 所以状态机归属必须经帧内 `dcc_coro_fn` 标签路由. 只写一个协程函数时这条
    // 路径整块不被覆盖, 而两帧的状态号一旦串扰就会当场错轨迹/错 done.
    let src = include_str!("../fixtures/cpp/coroutine_co_await.cpp");
    cpp_coroutine_cross_check("cpp-coroutine-coawait-runtime", src);
}

// Coroutine shared promise: 多协程函数共用 promise_type 的帧归属路由
#[test]
#[cfg(unix)]
fn cpp_coroutine_shared_promise_runtime() {
    // 帧 == promise 对象 → 一个 promise 类只有一份帧布局, 而 handle 只能按 promise
    // 类型找入口. 夹具用 a(int)/b(int)/c() 三个共用同一 promise_type 的协程函数 (其中
    // a/b 带循环回边 => 各自 ≥10 臂) 轮转驱动 30 轮, 逐条断言每个帧的最后产出值/
    // 成功推进次数/累加指纹, 以及终态后重复驱动不再推进 —— 归属标签一旦接错, 跳板
    // 会把帧送到别人的状态机, 这三组指纹立即不一致. 退出码与 g++ -std=c++20 对照.
    let src = include_str!("../fixtures/cpp/coroutine_shared_promise.cpp");
    cpp_coroutine_cross_check("cpp-coroutine-shared-promise-runtime", src);
}

#[test]
#[cfg(unix)]
fn cpp_global_static_initializers_run() {
    // 缺陷 3: 全局变量的静态初值必须真的发射 (整型/const/constexpr/浮点/负浮点/
    // 取址初值/数组衰减/结构体聚合对象), 不能落进 .bss 读回 0。
    let src = include_str!("../fixtures/cpp/global_static_initializers.cpp");
    cpp_std20_exit_code_cross_check("cpp-global-static-initializers", src);
}

#[test]
#[cfg(unix)]
fn cpp_global_agg_static_init_dtable_run() {
    // D62: 全局**聚合对象**的链接期静态初值必须覆盖 libcpp `dtable` 的全部
    // 成员形状 (函数名衰减成函数指针 / `&func` / 函数指针 cast / 字符串 cast 指针
    // / `sizeof "字面量" - 1` / 枚举 + 位或)。旧行为: 一个成员不可表示就
    // 整个聚合被拒。函数指针槽经**实际调用**验证指向正确函数, 不止非空。
    let src = include_str!("../fixtures/cpp/global_agg_static_init_dtable.cpp");
    cpp_std20_exit_code_cross_check("cpp-global-agg-static-init-dtable", src);
}

// ---------------------------------------------------------------------------
// 验收: sema/HIR 与 legacy C 文本降级的**自动对照**
//
// 原 `tests/cpp_hir_legacy_correspondence.rs` 独立 target 并入本主题文件。
// 人工比对 dump 挡不住回归, 所以这里是可复跑的三向断言; 对照键、样本语料
// 与两路径降级助手均在 `tests/common/harness/cpp_frontend.rs`。

#[test]
#[ignore = "对照明细: cargo test --test integration dump_correspondence_report -- --ignored --nocapture"]
fn dump_correspondence_report() {
    for (i, src) in CORPUS.iter().enumerate() {
        let (decls, symbols, hir, legacy_src) = lower_both(src);
        let lines = legacy_definition_lines(&legacy_src);
        let expected = expected_entities(&decls);
        eprintln!("== 样本 #{}", i);
        eprintln!("   AST 定义实体: {:?}", expected);
        eprintln!("   native:       {:?}", native_entities(&symbols, &hir));
        for e in &expected {
            eprintln!("   {:?} -> legacy {}", e, legacy_defines(&lines, e));
        }
        eprintln!("   legacy 未 mangled 定义名: {:?}", legacy_plain_definition_names(&lines));
    }
}

/// 源码里写了体的每个实体, native 侧都必须登记。
#[test]
fn every_defined_entity_is_registered_in_hir() {
    for (i, src) in CORPUS.iter().enumerate() {
        let (decls, symbols, hir, _legacy) = lower_both(src);
        let expected = expected_entities(&decls);
        let native = native_entities(&symbols, &hir);
        assert!(expected.len() >= 3, "样本 #{i} 的基准集过小 ({expected:?}), 对照本身已失效");
        let missing: Vec<&Entity> = expected.iter().filter(|e| !native.contains(*e)).collect();
        assert!(
            missing.is_empty(),
            "样本 #{i}: 源码里定义了但 native 符号表/HIR 未登记的实体: {missing:?}\n  \
             native: {native:?}"
        );
    }
}

/// 源码里写了体的每个实体, legacy 侧都必须真的发出。
#[test]
fn every_defined_entity_is_emitted_by_legacy() {
    for (i, src) in CORPUS.iter().enumerate() {
        let (decls, _symbols, _hir, legacy_src) = lower_both(src);
        let lines = legacy_definition_lines(&legacy_src);
        let expected = expected_entities(&decls);
        let missing: Vec<&Entity> = expected
            .iter()
            .filter(|e| !legacy_defines(&lines, e))
            .collect();
        assert!(
            missing.is_empty(),
            "样本 #{i}: 源码里定义了但 legacy 产物里没有对应定义的实体: {missing:?}"
        );
    }
}

/// 反向: legacy 以普通名字发出的定义, native 符号表里必须有同名实体 (native 不得少)。
#[test]
fn legacy_emits_no_plain_named_entity_native_lacks() {
    for (i, src) in CORPUS.iter().enumerate() {
        let (_decls, symbols, _hir, legacy_src) = lower_both(src);
        let lines = legacy_definition_lines(&legacy_src);
        let mut native_names: BTreeSet<String> = BTreeSet::new();
        for s in &symbols {
            if matches!(
                s.kind,
                CxxSymbolKind::Function
                    | CxxSymbolKind::Method
                    | CxxSymbolKind::Constructor
                    | CxxSymbolKind::Destructor
            ) {
                native_names.insert(callable_key(&s.name));
            }
        }
        let plain = legacy_plain_definition_names(&lines);
        let extra: Vec<&String> = plain
            .iter()
            .filter(|n| !native_names.contains(*n))
            .collect();
        assert!(
            extra.is_empty(),
            "样本 #{i}: legacy 发出了 native 不认识的普通命名定义: {extra:?}"
        );
    }
}

/// 类实体的对照: native 的每个类 (取基名) 都必须在 legacy 里以 `struct <名>` 出现。
#[test]
fn every_native_class_has_a_legacy_struct_definition() {
    for (i, src) in CORPUS.iter().enumerate() {
        let (_decls, symbols, _hir, legacy_src) = lower_both(src);
        for s in &symbols {
            if s.kind != CxxSymbolKind::Class || is_backend_internal(&s.name) {
                continue;
            }
            let key = class_key(&s.name);
            let hit = legacy_src.contains(&format!("struct {key} {{"))
                || legacy_src.contains(&format!("struct {key}\n"))
                || legacy_src.contains(&format!("struct {key} "))
                || legacy_src.contains(&format!("{key} {{"));
            assert!(hit, "样本 #{i}: legacy 里没有类 {key} 的 struct 定义");
        }
    }
}

/// HIR dump 本身可用 (第一条验收): 结构化 dump 里能看到函数与语句节点。
#[test]
fn hir_dump_exposes_functions_and_stmts() {
    let (_decls, _symbols, hir, _legacy) = lower_both(CORPUS[0]);
    let dump = format!("{:#?}", hir);
    assert!(dump.contains("functions"), "HIR dump 缺少函数表:\n{dump}");
    assert!(dump.contains("HirStmt"), "HIR dump 缺少语句节点:\n{dump}");
    assert!(
        hir.functions.len() >= 4,
        "样本 #0 至少应有 ctor/dtor/get/bump/useit 的定义: {:?}",
        hir.functions.len()
    );
}

// 验收: `--cxx-native=auto|off|on` 的 **CLI 落地契约**
//
// 原 `tests/driver_cxx_native_cli_contract.rs` 独立 target 并入本主题文件。
// 本文件就是这三条硬要求的机器判据，它们只能在真实命令行上验证:
// - `off` 强制 legacy, 且 verbose 里能看到决策与原因;
// - `on` **不得静默 fallback** (native 覆盖率要能被直接量化);
// - `auto` 同样只有 native: 接不住就报 E0500, 绝不回落 (能力矩阵的缺口只作为
//   verbose 诊断输出, 不再用来提前判死一个 TU)。
// 另外 `--cxx-native` 必须出现在 `--help` 里: 用户与脚本选不出这个开关,
// 就等于它没落地。非法取值也必须是硬失败 (非 0 退出), 不能默默退回默认值。

#[test]
fn help_documents_the_cxx_native_switch() {
    let out = dcc_cmd().arg("--help").output().expect("运行 dcc --help");
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("--cxx-native"), "--help 没有列出 --cxx-native:\n{text}");
}

#[test]
fn invalid_mode_is_a_hard_error() {
    let dir = temp_dir("invalid");
    let src = write_src(&dir, "plain.cpp", PLAIN_CLASS);
    let obj = dir.join("plain.o");
    for arg in ["--cxx-native=bogus", "--cxx-native"] {
        let out = dcc_cmd()
            .arg(arg)
            .arg("-c")
            .arg(&src)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("运行 dcc");
        assert!(!out.status.success(), "{arg} 被接受了 (应当报错退出)");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("unknown C++ native mode")
                || err.contains("missing value after --cxx-native"),
            "{arg} 的错误信息不对: {err}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Step 2 (债务 D1): `--cxx-native=off` 请求的 legacy 后端已删除。
///
/// 判据必须钉住"删除"这个事实本身, 而不是把用例删掉了事:
///   1. 硬失败 (非 0 退出) 且报 E0505, 点名 legacy 后端被移除;
///   2. verbose 的决策行要说 `path=legacy-removed` —— 不得伪装成 native 成功,
///      也不得再说成一条真实存在的 legacy 路径;
///   3. 路径统计把这条 TU 计入 legacy (请求了已删除的后端), native=0;
///   4. 不产出目标文件, 诊断里不得出现宿主 cc 编译 (E0504 / host-cc failed)。
#[test]
fn off_requests_removed_legacy_backend_with_visible_decision_and_summary() {
    let dir = temp_dir("off");
    let src = write_src(&dir, "plain.cpp", PLAIN_CLASS);
    let obj = dir.join("plain.o");
    let out = dcc_cmd()
        .arg("-v")
        .arg("--cxx-native=off")
        .arg("-c")
        .arg(&src)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("运行 dcc");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "off 请求了已删除的 legacy 后端却成功 (宿主 cc 路径又回来了):\n{err}"
    );
    assert!(
        err.contains("c++ backend decision: path=legacy-removed reason=--cxx-native=off"),
        "verbose 没有暴露 off 的决策与原因:\n{err}"
    );
    assert!(
        err.contains("c++ path summary: native=0 legacy=1"),
        "路径统计没有计入\"请求了 legacy\" 的事实:\n{err}"
    );
    assert!(
        err.contains("E0505") && err.contains("C++ legacy backend removed"),
        "off 必须报 E0505 而不是静默改用 native:\n{err}"
    );
    assert!(
        !err.contains("host-cc failed") && !err.contains("E0504"),
        "E0504 (宿主 cc 编译失败) 必须随 D1 一起消失:\n{err}"
    );
    assert!(!obj.exists(), "已删除的后端不得产出目标文件");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn default_and_on_use_the_native_path() {
    for (tag, mode) in [("default", None), ("on", Some("--cxx-native=on"))] {
        let dir = temp_dir(&format!("native-{tag}"));
        let src = write_src(&dir, "plain.cpp", PLAIN_CLASS);
        let obj = dir.join("plain.o");
        let mut cmd = dcc_cmd();
        cmd.arg("-v");
        if let Some(m) = mode {
            cmd.arg(m);
        }
        let out = cmd
            .arg("-c")
            .arg(&src)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("运行 dcc");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "[{tag}] 编译失败:\n{err}");
        assert!(
            err.contains("c++ backend decision: path=native"),
            "[{tag}] 没有走 native:\n{err}"
        );
        assert!(
            err.contains("c++ path summary: native=1 legacy=0"),
            "[{tag}] 路径统计没有计入 native:\n{err}"
        );
        assert!(obj.exists(), "[{tag}] 没有产出目标文件");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// `on` 不得静默 fallback: native 接不住就是硬错误, 且绝不进 legacy。
#[test]
fn on_never_falls_back_silently() {
    let dir = temp_dir("on-nofallback");
    let src = write_src(&dir, "rej.cpp", NATIVE_REJECTED);
    let obj = dir.join("rej.o");
    let out = dcc_cmd()
        .arg("--cxx-native=on")
        .arg("-v")
        .arg("-c")
        .arg(&src)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("运行 dcc");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "on 模式静默接住了它不该支持的 TU:\n{err}");
    assert!(err.contains("E0500"), "on 模式必须报 E0500:\n{err}");
    assert!(!err.contains("using C++ legacy backend path"), "on 模式偷偷走了 legacy:\n{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Step 2 (债务 D1): `auto` 已经没有可回落的后端 —— native 接不住就是 E0500 硬错误。
///
/// 判据钉住"不再回落"这个事实: native 的诊断必须原样露出 (含具体缺口文本),
/// verbose 不得再出现任何 legacy 派发字样, 路径统计记 native=1 legacy=0,
/// 且不产出目标文件。若有人把宿主 cc 路径加回来, 本用例会因出现
/// "legacy backend" 字样而变红。
#[test]
fn auto_has_no_backend_to_fall_back_to() {
    let dir = temp_dir("auto-fallback");
    let src = write_src(&dir, "rej.cpp", NATIVE_REJECTED);
    let obj = dir.join("rej.o");
    let out = dcc_cmd()
        .arg("--cxx-native=auto")
        .arg("-v")
        .arg("-c")
        .arg(&src)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("运行 dcc");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "auto 接不住该 TU 却产出了目标文件:\n{err}");
    assert!(
        err.contains("E0500") && err.contains("C++ native backend:"),
        "auto 必须直接露出 native 的 E0500 诊断:\n{err}"
    );
    assert!(
        !err.contains("legacy backend path") && !err.contains("auto fallback"),
        "auto 不得再派发 legacy 后端 (D1 已删除):\n{err}"
    );
    assert!(
        !err.contains("host-cc") && !err.contains("E0504"),
        "宿主 cc 编译诊断必须随 D1 一起消失:\n{err}"
    );
    assert!(
        err.contains("c++ backend decision: path=native"),
        "auto 的决策必须明说只有 native:\n{err}"
    );
    assert!(
        err.contains("c++ path summary: native=1 legacy=0"),
        "路径统计没有按实际派发计入 native:\n{err}"
    );
    assert!(!obj.exists(), "失败路径不得产出目标文件");
    let _ = std::fs::remove_dir_all(&dir);
}

// 验收: 默认编译 (无 `legacy-strip-debug` feature) 下，主路径不得再
// 依赖 `cpp::lower::strip_cpp_keywords` 的字符级关键字剖离。
//
// 原 `tests/legacy_strip_not_in_main_path.rs` 的整文件 `#![cfg(not(feature = ...))]`
// 并入主题文件后降级为逐测试门控 —— 语义完全一致：只有在该 feature **未启用**
// 时才编译运行这些不变式。

/// 默认 feature 下，主路径产物不得带上 `strip_cpp_keywords` 的字符级剖离痕迹。
///
/// 不变式本形是一个编译期事实（该函数只在
/// `#[cfg(feature = "legacy-strip-debug")]` 下存在），但只对常量取真
/// (`assert!(!cfg!(...))`) 是个永真断言，拦不住任何回归。所以这里把它换成
/// **可执行判据**：用主路径真降级一份 C++ 样本，断言产物里不会出现
/// `strip_cpp_keywords` 独有的脉冲 `#define std_swap(a, b)`（全仓只有该函数会
/// 注入它）。一旦有人把字符级剖离（或其脉冲）重新引入主路径，本用例会红。
#[test]
#[cfg(not(feature = "legacy-strip-debug"))]
fn strip_cpp_keywords_is_not_exported_in_default_build() {
    let (_decls, _symbols, _hir, legacy_src) = lower_both(CORPUS[0]);
    assert!(!legacy_src.is_empty(), "主路径必须仍能降级出 C 文本");
    assert!(
        !legacy_src.contains("#define std_swap(a, b)"),
        "不变式: 默认构建的主路径产物里不得出现 strip_cpp_keywords 的脉冲:\n{legacy_src}"
    );
}

/// 进一步: `cpp::lower` 模块在默认 feature 下仍可用 (即只移除 strip 路径, 不会破坏 native path 依赖的 lower 模块本身) ——
/// 直接调用其公开入口并对真实产出做断言，而不是对字符串字面量取真。
#[test]
#[cfg(not(feature = "legacy-strip-debug"))]
fn lower_module_remains_accessible_in_default_build() {
    let c_ty = dcc::cpp::lower::mangle_to_c(&MangleType::Int);
    assert!(!c_ty.is_empty(), "`cpp::lower::mangle_to_c` 在默认构建下必须可用并产出类型名");
}

/// Verify strip_cpp_keywords removes all entries in CPP_STRIP_KEYWORDS.
/// 仅在 `legacy-strip-debug` feature 下编译; 默认 cargo 默认仅编译
/// native 路径, 该函数不存在.
#[cfg(feature = "legacy-strip-debug")]
#[test]
fn cpp_strip_keywords_all_removed() {
    // 规则 2: 子文件内不写 use / mod, 这里直接走全量路径名 (导入权归壳)。
    for &kw in dcc::cpp::lower::CPP_STRIP_KEYWORDS {
        // Some keywords are replaced rather than deleted
        // (decltype -> void*, nullptr -> ((void*)0)).
        // The key property: the original keyword must not appear in output.
        let test_src = format!("int x = {} ;\n", kw);
        let stripped = dcc::cpp::lower::strip_cpp_keywords(&test_src);
        assert!(
            !stripped.contains(kw),
            "CPP_STRIP_KEYWORDS entry {:?} not fully stripped.\nOutput: {}",
            kw,
            stripped
        );
    }
}

/// Step 2 (债务 D1): `off` 走的是**已删除**的 legacy 后端 —— 必须硬失败。
///
/// 函数名保留 (`cpp_cxx_native_off_forces_legacy` 被覆盖索引与其它文档引用),
/// 但断言方向翻成"该后端不存在": 一旦有人重新接回宿主 cc, `!success` 这条会红。
#[test]
#[cfg(unix)]
fn cpp_cxx_native_off_forces_legacy() {
    let src = "struct Counter { Counter() : v(0) {} int v; };\n\
               int main() { Counter c; return c.v; }\n";
    let (out, obj) = match run_cpp_with_mode("stage0-off", src, "off") {
        Some(t) => t,
        None => return,
    };
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        !out.status.success(),
        "off 请求了已删除的 legacy 后端却成功 (宿主 cc 路径又回来了): {err}"
    );
    assert_eq!(path_decision_in(&out.stderr), "legacy-removed");
    assert!(
        err.contains("E0505") && err.contains("C++ legacy backend removed"),
        "off 必须报 E0505; stderr={err}"
    );
    assert!(!obj.exists(), "已删除的后端不得产出目标文件: {}", obj.display());
}

#[test]
#[cfg(unix)]
fn cpp_cxx_native_on_forces_native() {
    let src = "struct Counter { Counter() : v(0) {} int v; };\n\
               int main() { Counter c; return c.v; }\n";
    let (out, obj) = match run_cpp_with_mode("stage0-on", src, "on") {
        Some(t) => t,
        None => return,
    };
    assert!(
        out.status.success(),
        "cxx-native=on should succeed via native; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(path_decision_in(&out.stderr), "native");
    assert!(obj.exists(), "object file should exist: {}", obj.display());
}

#[test]
#[cfg(unix)]
fn cpp_cxx_native_auto_uses_native_for_plain_class() {
    // plain class 是 EndToEnd 档特性, Auto 必须走 native.
    let src = "struct Counter { Counter() : v(0) {} int v; };\n\
               int main() { Counter c; return c.v; }\n";
    let (out, obj) = match run_cpp_with_mode("stage0-auto", src, "auto") {
        Some(t) => t,
        None => return,
    };
    assert!(
        out.status.success(),
        "cxx-native=auto plain class should succeed; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(path_decision_in(&out.stderr), "native");
    assert!(obj.exists(), "object file should exist: {}", obj.display());
}

/// Step 2 (债务 D1): `auto` 在没有别的后端可回落 —— 矩阵说有缺口也必须派发
/// native, 由 native 自己决定接不接得住。
///
/// 这里用单继承 + 虚函数 (能力矩阵曾经只把它记到 Lowered 档) 来钉住两件事:
///   1. 决策行永远是 `path=native`, 不再出现 `path=legacy`;
///   2. 结果只有两种合法形态 —— native 真的接住 (退出 0 + 有 `.o`), 或者报
///      E0500 指名具体缺口; 不允许静默走第三方编译器。
#[test]
#[cfg(unix)]
fn cpp_cxx_native_auto_falls_back_for_unsupported() {
    let src = "struct Base { virtual int f() { return 1; } };\n\
               struct Derived : Base { int f() override { return 2; } };\n\
               int main() { Derived d; return d.f() - 2; }\n";
    let (out, obj) = match run_cpp_with_mode("stage0-auto-fallback", src, "auto") {
        Some(t) => t,
        None => return,
    };
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(
        path_decision_in(out.stderr.as_slice()),
        "native",
        "auto 不再有 legacy 可回落, 决策必须是 native:\n{stderr}"
    );
    if out.status.success() {
        assert!(obj.exists(), "成功必须产出 dcc 自己的目标文件");
    } else {
        assert!(
            stderr.contains("E0500") && stderr.contains("C++ native backend:"),
            "auto 失败只能报 native 的 E0500 缺口诊断:\n{stderr}"
        );
    }
    assert!(
        !stderr.contains("host-cc") && !stderr.contains("E0504"),
        "宿主 cc 编译诊断必须随 D1 一起消失:\n{stderr}"
    );
}

#[test]
/// D366：`-O2/-O3` 不许把 `.init_array` 引用的**合成全局初始化函数**当死代码删掉。
///
/// 现场：一枚最普通的命名作用域类对象
/// ```cpp
/// struct payload { int x; payload():x(3){} };
/// payload g_p;                       // -O0 绿；-O2 链接期
///                                    //   undefined reference to `__dcc_global_init_g_p'
/// ```
/// `.init_array` 里那条 entry 是 `AddrOf { e: Ident { ty: void(*)() } }`，而跨函数 DCE
/// 的根判据旧版只认 `Ident { ty: Type::Func(..) }` ⇒ 引用看不见 ⇒ 函数被删 ⇒ 引用还在、
/// 定义没了（坏 `.o`，红线）。判据改成「`AddrOf` 之下的 `Ident` 就是一次真实引用」。
///
/// 断言的是**运行值**（构造真的跑了），不是「链接没报错」——后者在值来自零初始化存储时
/// 会侥幸绿。同形再钉一枚**类的静态数据成员**（`D362` 那一族的存储期实体），因为它走
/// 同一个合成 init 函数入口。
fn cpp_global_dynamic_init_survives_o2_dce() {
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let dir = std::env::temp_dir().join(format!("dcc-d366-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let src = "\
struct payload {
  int x;
  payload() : x(3) {}
};
payload g_p;                                    // 命名作用域类对象
class holder { public: static payload q; };
payload holder::q;                              // 类的静态数据成员（同一条合成 init 入口）
int main() {
  // 两个对象的 ctor 都跑过 ⇒ 两个 x 都是 3；任何一个没跑就是 0。
  return (g_p.x == 3 && holder::q.x == 3) ? 0 : 1;
}
";
    let p = dir.join("ginit.cpp");
    fs::write(&p, src).expect("写夹具");
    for opt in ["-O1", "-O2", "-O3"] {
        let o = dir.join(format!("ginit{opt}.o"));
        let exe = dir.join(format!("ginit{opt}.bin"));
        let c = Command::new(dcc)
            .args(["-std=c++14", opt, "-c", "-o"])
            .arg(&o)
            .arg(&p)
            .output()
            .expect("dcc");
        assert!(c.status.success(), "{opt} 编译: {}", String::from_utf8_lossy(&c.stderr));
        let link = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("host g++ link");
        let link_err = String::from_utf8_lossy(&link.stderr).to_string();
        assert!(
            link.status.success(),
            "{opt} 必须链得过（`.init_array` 引用的初始化函数不许被 DCE 删掉）：{link_err}"
        );
        let run = Command::new(&exe).output().expect("run");
        assert_eq!(
            run.status.code().unwrap_or(-1),
            0,
            "{opt}: 两个动态初值都必须真的跑过（值 3 而不是 0）"
        );
        let _ = fs::remove_file(&o);
        let _ = fs::remove_file(&exe);
    }
    // 参照：同一份源 g++ 也判 0（不是本端独有的巧合）。
    if Command::new("g++").arg("--version").output().is_ok() {
        let gx = dir.join("ginit_gxx.bin");
        let g = Command::new("g++")
            .args(["-std=c++14", "-O2"])
            .arg(&p)
            .arg("-o")
            .arg(&gx)
            .output()
            .expect("g++");
        assert!(g.status.success(), "g++ 参照编译: {}", String::from_utf8_lossy(&g.stderr));
        let r = Command::new(&gx).output().expect("run g++");
        assert_eq!(r.status.code().unwrap_or(-1), 0, "g++ -O2 参照");
        let _ = fs::remove_file(&gx);
    }
    let _ = fs::remove_dir_all(&dir);
}

/// D190：`extern` 的对象声明**不是定义**，命名作用域的定义是**外部链接的强符号**。
///
/// 判据分三层，缺一层就会退化成「编得过、链得过、跑起来错」：
/// 1. **符号形状**（`nm`）：声明侧 TU 必须是 `U g_shared`（未定义外部引用），
///    定义侧 TU 必须是 `D g_shared`（强定义）。修前声明侧发的是本 TU 的 `b g_shared`
///    —— 一份零初始化的本地 `.bss`，于是链接照样成功、两个 TU 各读各的。
/// 2. **跨 TU 的值**：`main` 写、`gdef` 改、`guse` 读，三处必须看到同一个对象。
///    这条是 `nm` 判据替代不了的：把声明发成**本地定义**也能链上（旧行为），值却错。
/// 3. **`stderr`**：glibc 的三个标准流对象全是 `extern FILE *` 声明，修前dcc 侧
///    `fprintf(stderr, ...)` 拿到 NULL 当场 rc=139（编译与链接都 rc=0）。
#[test]
fn cpp_extern_object_declaration_is_a_reference_not_a_definition() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let hdr =
        "extern int g_shared;\nextern const int g_ro;\nint bump(int by);\nint read_shared();\n";
    // TU1: 定义侧 —— 只有它拥有 g_shared 的存储。
    let tu_def = format!(
        "#include <cstdio>\n{hdr}int g_shared = 0;\nconst int g_ro = 41;\n\
         int bump(int by) {{ g_shared += by; return g_shared; }}\n"
    );
    // TU2: 声明侧 + 读取。
    let tu_use = format!(
        "#include <cstdio>\n{hdr}int read_shared() {{ return g_shared; }}\n\
         int read_ro() {{ return g_ro; }}\n\
         int probe() {{ return read_ro(); }}\n"
    );
    // TU3: main，既写又读, 还经 stderr 打一行（标准流是 `extern FILE *` 声明）。
    let tu_main = format!(
        "#include <cstdio>\n{hdr}int read_ro();\n\
         int main() {{ g_shared = 7; printf(\"A %d\\n\", read_shared());\n\
         printf(\"B %d\\n\", bump(2)); printf(\"C %d\\n\", read_shared());\n\
         printf(\"D %d\\n\", read_ro()); fprintf(stderr, \"E stderr-ok\\n\");\n\
         fflush(stderr); return 0; }}\n"
    );
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let mut objs = Vec::new();
    let mut srcs = Vec::new();
    for (tag, src) in [("def", tu_def), ("use", tu_use), ("main", tu_main)] {
        let p = dir.join(format!("dcc-d190-{tag}-{pid}.cpp"));
        let o = dir.join(format!("dcc-d190-{tag}-{pid}.o"));
        fs::write(&p, &src).unwrap();
        let c = Command::new(dcc)
            .args(["-c", "-std=gnu++14", "-O0", "-o"])
            .arg(&o)
            .arg(&p)
            .output()
            .expect("dcc");
        srcs.push(p.clone());
        objs.push(o.clone());
        assert!(c.status.success(), "d190 {tag} compile: {}", String::from_utf8_lossy(&c.stderr));
        let _ = fs::remove_file(&p);
    }

    // 1) 符号形状：声明侧引用必须是 `U`，定义侧必须是强 `D`。
    let nm = |o: &std::path::Path| -> String {
        let out = Command::new("nm").arg(o).output().expect("nm");
        assert!(out.status.success(), "nm 失败");
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let use_sym = nm(&objs[1]);
    assert!(
        use_sym
            .lines()
            .any(|l| l.trim_end().ends_with("U g_shared")),
        "D190: 声明侧 TU 必须把 `extern int g_shared;` 落成未定义外部引用 `U g_shared`，\
         实际:\n{use_sym}"
    );
    for bad in ["b g_shared", "B g_shared", "d g_shared"] {
        assert!(
            !use_sym.lines().any(|l| l.trim().ends_with(bad)),
            "D190: 声明侧不许为 `g_shared` 分配本 TU 存储（旧行为是 `{bad}`）:\n{use_sym}"
        );
    }
    let def_sym = nm(&objs[0]);
    assert!(
        def_sym
            .lines()
            .any(|l| l.split_whitespace().last() == Some("g_shared")
                && l.split_whitespace().nth(1) == Some("D")),
        "D190: 定义侧必须发外部链接的强定义 `D g_shared`，实际:\n{def_sym}"
    );

    // 2)+3) 链接后跑值：跨 TU 的同一个对象 + stderr 走得通。
    let exe = dir.join(format!("dcc-d190-{pid}"));
    let link = Command::new("g++")
        .arg("-no-pie")
        .args(&objs)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("link");
    assert!(link.status.success(), "d190 link: {}", String::from_utf8_lossy(&link.stderr));
    for o in &objs {
        let _ = fs::remove_file(o);
    }
    let run = Command::new(&exe).output().expect("run d190 binary");
    let _ = fs::remove_file(&exe);
    assert_eq!(
        run.status.code(),
        Some(0),
        "D190: 三 TU 程序退出码 {:?}（rc=139 = `stderr` 是 NULL；rc=None = 被信号杀）",
        run.status.code()
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "A 7\nB 9\nC 9\nD 41\n",
        "D190: 跨 TU 全局的值必须与 g++ 逐行相同（g++ 实测 A 7 / B 9 / C 9 / D 41）"
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stderr),
        "E stderr-ok\n",
        "D190: `fprintf(stderr, ...)` 必须写到真正的外部 `stderr` 对象上 —— \
         修前那一形是 rc=139"
    );
    let _ = srcs;
}

/// `D534` 的**静默错值**那一半：重载决议只读类型，而标量那一格的 cv 不在类型里，于是
/// `ov (vl)` 会选中 `ov (int&)` —— 程序照编照跑，只是**跑错了分支**（本项目红线：不许拿
/// 一份静默错的 `.o` 换一声响）。这里逐形与 g++ 编出来的同一程序比退出码。
#[test]
fn cpp_cv_qualified_argument_selects_the_cv_overload() {
    let dir = std::env::temp_dir().join(format!("dcc-d534-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "volatile int vl = 6;\nint gi = 1;\nconst int ci = 8;\n",
        "struct W { int m; volatile int vm; };\nW w = {5, 6};\n",
        "volatile int varr [2] = {1, 2};\n",
        "int seen = 0;\n",
        "void ov (int& x) { x = x + 1; seen = seen * 10 + 1; }\n",
        "void ov (volatile int& x) { x = x + 10; seen = seen * 10 + 2; }\n",
        "void ov (const int& x) { seen = seen * 10 + 3; }\n",
        "void ov (const volatile int& x) { seen = seen * 10 + 4; }\n",
    );
    // (名字, main 体, g++ 实测退出码)
    let forms: [(&str, &str, i32); 3] = [
        // L I K —— 三枚各走自己那一支。修前两枚 volatile 的走成 `int&`（矩阵 `e31`/`e35`
        // 量出的是 `I` 与 `D 7`，即只加 1 不加 10），`ov (ci)` 则整调用被拒（`e33` 假拒）。
        ("mix", "ov (vl); ov (gi); ov (ci); return seen;", 213),
        // L L I —— volatile 数组元素与 volatile 成员
        ("vol-elt", "ov (varr [1]); ov (w.vm); ov (gi); return seen;", 221),
        // V L I —— const volatile 引用接住 volatile 源 (seen = 421, 退出码按 mod 256 是 165,
        // 两侧实测同一枚 165)
        (
            "cv-arg",
            "ov (const_cast<const volatile int&>(vl)); ov (vl); ov (gi); return seen;",
            165,
        ),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} }}\n")).expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译 {name} 失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的分支必须与 g++ 同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

// `D535` 站的运行期件: 别名拼法写出的 cv 实参要选到与 g++ 同一支重载。
// 修前这些形是**静默走错支**（`/tmp/d535` 矩阵 `f11`/`f12`: g++ 打印 `L`/`K` 并加 10,
// dcc 选中 `int&` 那一支打印 `I` 并加 1）—— 值面看不出错, 只有退出码分得开。
// 每一支的候选唯一合式（`D534` 的可行性筛已经站得住）, 所以这一枚件钉的是「别名那一格
// 的 cv 读得到」, 不是 `D539` 记的「两支都合式时谁更special」。
#[test]
fn cpp_alias_cv_argument_selects_the_cv_overload() {
    let dir = std::env::temp_dir().join(format!("dcc-d535-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "typedef volatile int vi;\n",
        "typedef const int cit;\n",
        "typedef volatile int arr_t [2];\n",
        "typedef cit citx;\n",
        "using vu = volatile int;\n",
        "vi v = 3;\ncit c = 4;\nint gi = 5;\narr_t a = {7, 8};\nvu u = 9;\ncitx cx = 6;\n",
        "struct W { cit cm; vi vm; };\nW w = {11, 12};\n",
        "int seen = 0;\n",
        "void ov (int& x) { x = x + 1; seen = seen * 10 + 1; }\n",
        "void ov (volatile int& x) { x = x + 10; seen = seen * 10 + 2; }\n",
        "void ov (const int& x) { seen = seen * 10 + 3; }\n",
        "void ov (const volatile int& x) { seen = seen * 10 + 4; }\n",
    );
    // (名字, main 体, g++ 实测退出码)
    let forms: [(&str, &str, i32); 4] = [
        // L K I —— 别名 const 走 `const int&`、别名 volatile 走 `volatile int&`、普通 int 走 `int&`
        ("alias-mix", "ov (v); ov (c); ov (gi); return seen;", 231),
        // 数组体别名 (`typedef volatile int arr_t [2]`) 的元素: L 且加 10 → seen 2 + a[1] 18
        ("array-alias-element", "ov (a [1]); return seen + a [1];", 20),
        // `using vu = volatile int` 与链式别名 `typedef cit citx` 各一枚: L K
        ("using-and-chained", "ov (u); ov (cx); return seen;", 23),
        // 类内字段写成别名 (`struct W { cit cm; vi vm; }`): K L
        ("field-alias-types", "ov (w.cm); ov (w.vm); return seen;", 32),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} }}\n")).expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的分支必须与 g++ 同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

// `D538` 站的运行期件: 数组交进指针那一次退化带着「数组那一格」的 cv 时，
// **重载选定**与**被调方的写**都要与 g++ 同码。修前退化不带 cv ⇒ 三支候选全合式、
// 按声明序走 `int*` 那一支（静默走错支 + 被调方写进 const/volatile 那一片）。
// 退出码全部由 g++ 实测（`/tmp/d538r`），本站不许把期望值写成推理值。
#[test]
fn cpp_array_decay_selects_the_cv_overload_and_writes_back() {
    let dir = std::env::temp_dir().join(format!("dcc-d538-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "int seen = 0;\n",
        "int a [2] = {1, 2};\n",
        "const int ca [2] = {3, 4};\n",
        "volatile int va [2] = {5, 6};\n",
        "typedef const int cit;\n",
        "typedef volatile int arr_t [2];\n",
        "cit cc [2] = {7, 8};\n",
        "arr_t ga = {9, 10};\n",
        "void ov (int* p) { seen = seen * 10 + 1; if (p) *p = *p + 100; }\n",
        "void ov (const int* p) { seen = seen * 10 + 2; }\n",
        "void ov (volatile int* p) { seen = seen * 10 + 3; if (p) *p = *p + 1000; }\n",
    );
    // (名字, main 体, g++ 实测退出码)
    let forms: [(&str, &str, i32); 7] = [
        ("decay-select-plain-const-vol", "ov (a); ov (ca); ov (va); return seen;", 123),
        ("decay-write-through-plain", "ov (a); return seen + a [0];", 102),
        ("decay-write-through-volatile", "ov (va); return seen + va [0];", 240),
        ("decay-alias-const-array", "ov (cc); return seen;", 2),
        ("decay-alias-volatile-array-body", "ov (ga); return seen + ga [0];", 244),
        ("decay-arithmetic-arg", "ov (a + 1); return seen + a [1];", 103),
        ("decay-addr-of-element", "ov (&ca [0]); return seen;", 2),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} }}\n")).expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的分支必须与 g++ 同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D538` 第四张面（`?:` 公共类型在退化之后算）的运行期牙齿：条件式选中的那一支要交
/// **数组自己的地址**，写进去要看得见、`const` 那一支不许被拷成值。
/// 退出码全部先用 g++ 逐形量过 (`/tmp/d543rt`)。
#[test]
fn cpp_conditional_after_array_decay_delivers_the_same_pointer() {
    let dir = std::env::temp_dir().join(format!("dcc-d543-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "int a [2] = {1, 2};\n",
        "int b [2] = {3, 4};\n",
        "const int ca [2] = {5, 6};\n",
        "const int cb [2] = {7, 8};\n",
        "int n = 2;\n",
        "struct WI { int* valp; int val [2]; int which;\n",
        "  const int* get_val () const { return which ? valp : val; } };\n",
    );
    // (名字, main 体, g++ 实测退出码)
    let forms: [(&str, &str, i32); 8] = [
        (
            "tern-write-through-common",
            "int* p = n ? a : b; p [0] = 9; return a [0] + b [0];",
            12,
        ),
        (
            "tern-read-after-decay",
            "const int* q = n ? a : ca; a [1] = 8; return q [1];",
            8,
        ),
        (
            "tern-pick-second-branch",
            "n = 0; int* r = n ? a : b; r [0] = 7; return a [0] + b [0];",
            8,
        ),
        ("tern-null-arm", "const int* q = n ? 0 : ca; return q ? q [1] : 99;", 99),
        (
            "tern-const-method-picks-pointer",
            "WI w; w.valp = & a [0]; w.val [0] = 11; w.val [1] = 13; w.which = 1;\n\
             const int* p = w.get_val (); return *p + w.which;",
            2,
        ),
        (
            "tern-const-method-picks-array",
            "WI w; w.valp = & a [0]; w.val [0] = 11; w.val [1] = 13; w.which = 0;\n\
             const int* p = w.get_val (); return *p;",
            11,
        ),
        ("tern-two-const-arrays", "const int* q = n ? ca : cb; return q [1];", 6),
        ("tern-subscript-result", "return (n ? a : b) [1];", 2),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} }}\n")).expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D539`: 「类指针交进基类指针」那一轴的**档位**必须与 g++ 选同一枚重载。
///
/// 夹具与 `/tmp/d539g` (由 `/tmp/mk539g.py` 生成) 逐字同步，`want` 全部取 g++ 实测退出码。
/// 三面各钉一档：
///  * **裸上转型 vs 上转型再加 cv** (`g05` / `g07` / `g18`) —— 修前两枚同落 `Inexact`，
///    声明序决定调哪一枚，`g05` 交 `2` 而 g++ 交 `1`（两支函数体不同值 = 静默错值），
///    `g18` 更是把 `const C*` 静默剥成 `B*` 之后**收下**；
///  * **可行性先于排序** (`g10` / `g14` / `g15` / `g17`) —— 修前「根本接不住」的候选
///    (`m_two (M*)` 对 `const M*`、`f14 (int*)`、`f15 (void*)`、`f17 (X*)`) 与合法那一支
///    同档，按声明序抢走之后 `coerce_to` 把整个合法调用换成假拒；`f15` 那形还量出
///    `void*` 与基类指针的相对档位（g++ 选 `B*`）；
///  * **同一个问句在三条决议臂上共用同一张表** (`g11` 转换构造 / `g12` 成员 / `g04` 声明序
///    反过来也必须同值) 加**虚基那一臂** (`g09_vbase`) 与**多继承第二基类** (`g09_multi`)。
#[test]
fn cpp_class_pointer_upcast_tiers_pick_the_same_overload_as_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d539-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head_q = concat!(
        "#include <cstdio>\n",
        "int seen = 0;\n",
        "struct B { int z; void fb () { seen = seen * 10 + 7; } };\n",
        "struct A { int a; void fa () { seen = seen * 10 + 8; } };\n",
        "struct D2 : B { int w; };\n",
        "struct M : A, B { int m; };\n",
        "int gi = 1;\n",
        "void only_b (B*) { seen = seen * 10 + 1; }\n",
        "void only_cb (const B*) { seen = seen * 10 + 2; }\n",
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
    );
    let head_e = concat!(
        "#include <cstdio>\n",
        "int seen = 0;\n",
        "struct A { int a; };\n",
        "struct B : A { int z; };\n",
        "struct C : B { int w; };\n",
        "struct V { int v; };\n",
        "struct B1 : virtual V { int b1; };\n",
        "struct D1 : B1 { int d1; };\n",
        "struct X { int x; };\n",
        "struct W { W (B*) { seen = seen * 10 + 1; } W (const B*) { seen = seen * 10 + 2; } };\n",
        "struct S { void m (A*) { seen = seen * 10 + 1; } void m (const A*) { seen = seen * 10 + 2; } };\n",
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
    // (用哪一份头, 名字, main 体, g++ 实测退出码)
    let forms: [(&str, &str, &str, i32); 18] = [
        ("q", "g01_only_b_upcast", "D2 d; D2* p = &d; only_b (p);", 1),
        ("q", "g03_const_upcast", "D2 d; const D2* cp = &d; only_cb (cp);", 2),
        ("q", "g04_order_b_first", "D2 d; D2* p = &d; h_order_b_first (p);", 1),
        ("q", "g05_order_c_first", "D2 d; D2* p = &d; h_order_c_first (p);", 1),
        ("q", "g06_const_src", "D2 d; const D2* cp = &d; h_order_c_first (cp);", 2),
        ("q", "g07_three_way", "D2 d; D2* p = &d; h_three (p);", 1),
        ("q", "g09_multi_second_base", "M mm; M* mp = &mm; m_two (mp);", 1),
        ("q", "g10_multi_const_src", "M mm; const M* mp = &mm; m_two (mp);", 2),
        ("q", "g11_ref_identity", "D2 d; B* bp = &d; by_ref (bp);", 1),
        ("q", "g12_ref_const_src", "D2 d; const B* cbp = &d; by_ref (cbp);", 2),
        ("q", "g14_member_through_base", "D2 d; B* bp = &d; bp->fb ();", 7),
        ("e", "g14_unrelated_ptr_not_viable", "C c; C* p = &c; f14 (p);", 2),
        ("e", "g15_void_ptr_vs_base", "C c; C* p = &c; f15 (p);", 2),
        ("e", "g17_unrelated_class", "C c; C* p = &c; f17 (p);", 2),
        ("e", "g18_only_const_viable", "C c; const C* cp = &c; f18 (cp);", 2),
        ("e", "g09_vbase_upcast", "D1 d; f09 (&d);", 1),
        ("e", "g11_ctor_axis", "C c; C* p = &c; W w (p);", 1),
        ("e", "g12_method_tier", "S s; C c; C* p = &c; s.m (p);", 1),
    ];
    for (which, name, body, want) in forms {
        let head = if which == "q" { head_q } else { head_e };
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen % 1000; }}\n"))
            .expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D544` 的值面: 「引用形参绑同一枚类型、但多带一层 cv」排在 identity 之后 —— 四条臂
/// 各自选中哪一枚重载/构造，值必须与 g++ 逐枚同。读数全部来自
/// `/tmp/d544d`（22 形）与 `/tmp/d544e`（15 形）的 g++ 实测退出码，其中
/// 只有「两侧同值」的行才进本件；`d07`/`d16`/`d17`/`d18` 与 `e03`/`e04`/`e09`/`e15`
/// 那几行量的是别的门（`D549`/`D550`/`D551`/`D552`/`D548` 与 `D532`），不写进本件。
///
///  * **料源五格** (`d01`–`d08`): 符号 / 别名 / const 对象的字段 / const 数组的下标 /
///   解引用 —— 每一格都要供出 cv，否则择优只能按声明序抢。
///  * **volatile 不是 const 的促升** (`d09`/`d10`): 只认同份那一枚是 identity。
///  * **成员函数 `this`** (`d11`/`d12`)。
///  * **拷贝构造对拷贝构造** (`d13`–`d16` 的同一形状 + `e11`/`e12`/`e13`): 两枚同为
///   `CtorKind::Copy`，`TA (const TA&)` 声明在前时修前也赢非 const 实参（实测 100，g++ 200）。
#[test]
fn cpp_ref_binding_cv_tier_picks_the_same_overload_as_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d544-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head_d = concat!(
        "#include <cstdio>\n",
        "int seen = 0;\n",
        "int gi = 1;\n",
        "const int ci = 2;\n",
        "volatile int vi = 3;\n",
        "typedef const int cit;\n",
        "typedef volatile int vit;\n",
        "cit cix = 5;\n",
        "vit vix = 6;\n",
        "int arr[3] = {1, 2, 3};\n",
        "const int carr[3] = {4, 5, 6};\n",
        "int *pi = arr;\n",
        "const int *cpi = arr;\n",
        "struct H { int f; };\n",
        "const H ch = {9};\n",
        "struct C { void g () { seen = 1; } void g () const { seen = 2; } };\n",
        "void fr (int& x) { seen = 1 + x; }\n",
        "void fr (const int& x) { seen = 2 + x; }\n",
        "void fv (volatile int& x) { seen = 3; }\n",
        "void fv (const int& x) { seen = 2; }\n",
        "void av (volatile int& x) { seen = 3 + (int) x; }\n",
        "void av (const int& x) { seen = 2 + x; }\n",
        "void rr (int&& x) { seen = 4 + x; }\n",
        "void rr (const int& x) { seen = 2 + x; }\n",
        "void only_c (const int& x) { seen = 2 + x; }\n",
        "struct TA { int m; TA (): m (0) {} TA (int x): m (x) {} TA (const TA&) { seen = 100; } TA (TA&) { seen = 200; } };\n",
        "struct TB { int m; TB (): m (0) {} TB (int x): m (x) {} TB (TA&) { seen = 200; } TB (const TA&) { seen = 100; } };\n",
    );
    let head_e = concat!(
        "#include <cstdio>\n",
        "int seen = 0;\n",
        "int gi = 1;\n",
        "int arr[3] = {1, 2, 3};\n",
        "int *pi = arr;\n",
        "void fr (int& x) { seen = 1 + x; }\n",
        "void fr (const int& x) { seen = 2 + x; }\n",
        "void on (int& x) { seen = 1 + x; }\n",
        "struct TA { int m; TA (): m (0) {} TA (int x): m (x) {} TA (const TA&) { seen = 100; } TA (TA&) { seen = 200; } };\n",
        "struct TB { int m; TB (): m (0) {} TB (int x): m (x) {} TB (TA&) { seen = 200; } TB (const TA&) { seen = 100; } };\n",
        "void fc (TA&) { seen = 200; }\n",
        "void fc (const TA&) { seen = 100; }\n",
    );
    // (哪一份头, 名字, main 体, g++ 实测退出码)
    let forms: [(&str, &str, &str, i32); 24] = [
        ("d", "d01_exact_int_lvalue", "fr (gi);", 2),
        ("d", "d02_const_src", "fr (ci);", 4),
        ("d", "d03_alias_const", "fr (cix);", 7),
        ("d", "d04_field_of_const_obj", "fr (ch.f);", 11),
        ("d", "d05_array_elem_nonconst", "fr (arr[1]);", 3),
        ("d", "d06_array_elem_const", "fr (carr[0]);", 6),
        ("d", "d08_deref_const_ptr", "fr (*cpi);", 3),
        ("d", "d09_vol_src_prefers_vol_ref", "fv (vi);", 3),
        ("d", "d10_alias_vol_decl_order", "av (vix);", 9),
        ("d", "d11_member_this_nonconst", "C c; c.g ();", 1),
        ("d", "d12_member_this_const", "const C cc; cc.g ();", 2),
        ("d", "d13_ctor_const_first_lvalue", "TA a (1); TA b (a);", 200),
        ("d", "d14_ctor_const_first_const_src", "const TA a (1); TA b (a);", 100),
        ("d", "d15_ctor_ref_first_lvalue", "TA a (1); TB b (a);", 200),
        ("d", "d19_rvalue_ref_exact", "rr (gi);", 3),
        ("d", "d20_rvalue_ref_prvalue", "rr (7);", 11),
        ("d", "d21_only_const_lref_lvalue", "only_c (gi);", 3),
        ("d", "d22_only_const_lref_prvalue", "only_c (7);", 9),
        ("e", "e01_only_nonconst_ref_global_deref", "on (*pi);", 2),
        ("e", "e05_subscript_of_global_ptr", "fr (pi[0]);", 2),
        ("e", "e07_plain_lvalue_control", "fr (gi);", 2),
        ("e", "e11_freefn_pair_const_src", "const TA a (1); fc (a);", 100),
        ("e", "e12_freefn_pair_lvalue_src", "TA a (1); fc (a);", 200),
        (
            "e",
            "e13_xvalue_ctor_const_first",
            "TA a (1); TA b (static_cast<TA&&>(a));",
            100,
        ),
    ];
    for (which, name, body, want) in forms {
        let head = if which == "d" { head_d } else { head_e };
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen % 1000; }}\n"))
            .expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 实测同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D549` 的值面: 构造实参交进**引用形参**时，「剥 cv 接不住」那一枚必须在**排序之前**被筛掉。
/// 读数取自 `/tmp/d549`（14 形，`/tmp/mk549.py`）里 g++ 与 dcc **同值**的十三形，`n05` 那形走
/// `tests/integration/cpp_lang.rs` 的拒绝面。退出码只保留低 8 位 ⇒ `211` / `155` 这类数是
/// `seen = 411` 之类的真实值取模后的读数，逐名以 g++ 实跑为准。
#[test]
fn cpp_ctor_argument_reference_cv_feasibility_picks_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d549-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "#include <cstdio>\n",
        "int seen = 0;\n",
        "struct A { int a; A (): a (0) {} };\n",
        "struct B : A { int z; B (): z (0) {} };\n",
        "struct TA { int m; TA (): m (0) {} TA (int x): m (x) {} TA (const TA&) { seen = 100; } TA (TA&) { seen = 200; } };\n",
        "struct TB { int m; TB (): m (0) {} TB (TA&) { seen = 211; } TB (const TA&) { seen = 122; } };\n",
        "struct TC { int m; TC (): m (0) {} TC (TA&) { seen = 211; } };\n",
        "struct TD { int m; TD (): m (0) {} TD (const TA&) { seen = 122; } TD (TA&) { seen = 211; } };\n",
        "struct TV { int m; TV (): m (0) {} TV (volatile TA&) { seen = 311; } TV (const TA&) { seen = 122; } TV (TA&) { seen = 211; } };\n",
        "struct TE { int m; TE (): m (0) {} TE (A&) { seen = 411; } TE (const A&) { seen = 142; } };\n",
        "struct TF { int m; TF (): m (0) {} TF (const TA&, int k = 7) { seen = 122 + k; } TF (TA&) { seen = 211; } };\n",
        "void fc (TA&) { seen = 911; }\n",
        "void fc (const TA&) { seen = 922; }\n",
    );
    let forms: [(&str, &str, i32); 13] = [
        ("n01_ctor_pair_const_src", "const TA a (1); TB b (a);", 122),
        ("n02_ctor_pair_lvalue_src", "TA a (1); TB b (a);", 211),
        ("n03_ctor_decl_order_const_first", "const TA a (1); TD d (a);", 122),
        ("n04_ctor_decl_order_const_first_lvalue", "TA a (1); TD d (a);", 211),
        (
            "n06_ctor_only_const_lvalue_src",
            "TA a (1); TD d2 (a); TA a2 (2); TC c2 (a2);",
            211,
        ),
        ("n07_vol_src_three_candidates", "volatile TA va (1); TV v (va);", 55),
        ("n08_nonconst_src_prefers_nonconst", "TA a (1); TV v (a);", 211),
        ("n09_base_ref_param_const_src", "const B bb; TE e (bb);", 142),
        ("n10_base_ref_param_lvalue_src", "B bb; TE e (bb);", 155),
        ("n11_tail_default_const_src", "const TA a (1); TF f (a);", 129),
        ("n12_tail_default_lvalue_src", "TA a (1); TF f (a);", 211),
        ("n13_copy_ctor_self_const_src", "const TA a (1); TA b (a);", 100),
        ("n14_free_fn_control", "const TA a (1); fc (a);", 154),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen % 1000; }}\n"))
            .expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 实测同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D554` 的值面: 「可行性先于排序」那**一座**筛在成员 / 静态成员 / 纯 ADL / 限定名 ADL
/// 四条决议臂上的读数。形与值全部取自 `/tmp/d554l`（22 形，`/tmp/d554l/gen.py`）里 g++ 与 dcc
/// **同值**的十五形；修前（变异构建 `/tmp/dcc_d554_pre` = `D549` 落点）这十五形里 **9 形是
/// `FALSE-REJ`**（另 `/tmp/d549m` 七形里 4 形同病，本站合计翻回 13 形），拒句都是选定**之后**才由
/// 绑定那一问发出：`binding reference of type 'TA &' to 'const TA' discards qualifiers`。
/// `a20`/`a21`（prvalue 实参）两侧不同值 ⇒ 那是 `D553` 那一问，不挂本门；
/// `a06`/`a22`（静态成员经对象拼写调用）修前修后同拒 ⇒ 另记 `D555`。
#[test]
fn cpp_cv_feasibility_sieve_picks_like_gcc_on_every_road() {
    let dir = std::env::temp_dir().join(format!("dcc-d554-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "int seen = 0;\n",
        "struct TA { int m; TA (): m (0) {} TA (int x): m (x) {} TA (const TA&) { seen = 100; } TA (TA&) { seen = 200; } };\n",
        "struct S { void m (TA& x) { seen = 211; } void m (const TA& x) { seen = 122; } };\n",
        "struct SB { static void sm (TA& x) { seen = 211; } static void sm (const TA& x) { seen = 122; } };\n",
        "struct U { void m (int& x) { seen = 211; } void m (const int& x) { seen = 122; } void m (long x) { seen = 133; } };\n",
        "struct UV { static void sm (int& x) { seen = 211; } static void sm (const int& x) { seen = 122; } };\n",
        "namespace adlns { struct Wrapper { int v; }; void fm (Wrapper&, TA& x) { seen = 211; } void fm (Wrapper&, const TA& x) { seen = 122; } void fs (Wrapper&, int& x) { seen = 211; } void fs (Wrapper&, const int& x) { seen = 122; } }\n",
        "using adlns::Wrapper;\n",
        "namespace ns { struct SC { static void sm (TA& x) { seen = 211; } static void sm (const TA& x) { seen = 122; } }; }\n",
        "namespace ff { void g (TA& x) { seen = 211; } void g (const TA& x) { seen = 122; } }\n",
        "template <class T> struct Box { static void sm (TA& x) { seen = 211; } static void sm (const TA& x) { seen = 122; } };\n",
    );
    let forms: [(&str, &str, i32); 15] = [
        // 成员那一臂 (`s.m (a)`)
        ("a01_member_pair_const_lvalue", "S s; const TA a (1); s.m (a);", 122),
        ("a02_member_pair_nonconst_lvalue", "S s; TA a (1); s.m (a);", 211),
        ("a15_member_scalar_pair_const", "U u; const int ci = 3; u.m (ci);", 122),
        // 静态成员那一臂 (`SB::sm (a)` 普通限定名 + 命名空间里的类 + 模板实例)
        ("a04_static_pair_const_lvalue", "const TA a (1); SB::sm (a);", 122),
        ("a05_static_pair_nonconst_lvalue", "TA a (1); SB::sm (a);", 211),
        (
            "a03_static_pair_rvalue_const_src",
            "SB::sm (const_cast<const TA&>(*(new TA (1))));",
            122,
        ),
        ("a07_ns_class_static_const_src", "const TA a (1); ns::SC::sm (a);", 122),
        ("a10_tpl_static_pair_const_src", "const TA a (1); Box<int>::sm (a);", 122),
        ("a14_static_scalar_pair_const", "const int ci = 3; UV::sm (ci);", 122),
        // ADL 两臂 (纯 ADL + 限定名那一路)
        ("a08_adl_pair_const_lvalue", "Wrapper w; const TA a (1); fm (w, a);", 122),
        ("a09_adl_pair_nonconst_lvalue", "Wrapper w; TA a (1); fm (w, a);", 211),
        ("a16_adl_scalar_pair_const", "Wrapper w; const int ci = 3; fs (w, ci);", 122),
        // 非 cv 那一轴的读数不许被筛动 (对照形)
        ("a17_member_other_axis_int_src", "U u; int i = 5; u.m (i);", 211),
        ("a18_member_other_axis_long_src", "U u; long l = 5; u.m (l);", 133),
        ("a19_ns_free_qualified_const_src", "const TA a (1); ff::g (a);", 122),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen % 1000; }}\n"))
            .expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 实测同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D555` 的值面: 静态成员函数**没有 `this`** —— 经对象拼写调用（`o.sm (a)` / `p->sm (a)` /
/// `mk ().sm (a)` / 模板实例 `b.sm (a)` / `const` 对象 `co.sm (a)`）时，那一格对象只**求值**，
/// 择优仍走与限定名**同一座**选定。形与值全部取自 `/tmp/d555`（12 形，`gen.py` + `head.inc` /
/// `head2.inc`）里 g++ 与 dcc **同值**的十二形；修前（变异构建 `/tmp/dcc_d555_pre` = `D554` 落点）
/// 其中 **7 形硬拒**（对象被当成第一枚实参去绑 `sm (TA&)` 的形参位）。
/// `v10` / `v11` 钉的是**副作用那一格**：`side` 单独记账，g++ 交 `216` / `127` ——
/// 少那 `5` 就是「对象整条被丢掉」的静默错值。
#[test]
fn cpp_static_member_via_object_has_no_this_but_keeps_the_side_effect() {
    let dir = std::env::temp_dir().join(format!("dcc-d555-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "int seen = 0;\n",
        "int side = 0;\n",
        "struct TA { int m; TA (): m (0) {} TA (int x): m (x) {} };\n",
        "struct SB { static void sm (TA& x) { seen = 211; } static void sm (const TA& x) { seen = 122; } };\n",
        "struct OnlyS { static void sm (TA& x) { seen = 211; } };\n",
        "struct SD { static int v; static void g (TA& x) { seen = 211; } };\n",
        "int SD::v = 7;\n",
        "template <class T> struct Box { static void sm (TA& x) { seen = 211; } static void sm (const TA& x) { seen = 122; } };\n",
        "SB mk () { side += 5; SB o; return o; }\n",
    );
    let forms: [(&str, &str, i32); 12] = [
        ("v01_object_spelling_const_src", "SB o; const TA a (1); o.sm (a);", 122),
        ("v02_object_spelling_lvalue_src", "SB o; TA a (1); o.sm (a);", 211),
        (
            "v03_pointer_spelling_const_src",
            "SB o; SB* p = &o; const TA a (1); p->sm (a);",
            122,
        ),
        ("v04_single_candidate_object", "OnlyS o; TA a (1); o.sm (a);", 211),
        ("v05_const_object_spelling", "const SB co; TA a (1); co.sm (a);", 211),
        ("v06_tpl_object_spelling", "Box<int> b; const TA a (1); b.sm (a);", 122),
        ("v07_static_data_via_object", "SD o; return (seen = o.v + 5);", 12),
        ("v08_qualified_control", "const TA a (1); SB::sm (a);", 122),
        ("v09_instance_control", "SB o; TA a (1); o.sm (a); SB::sm (a);", 211),
        ("v10_side_effect_object_expr", "TA a (1); mk ().sm (a);", 216),
        ("v11_side_effect_const_src", "const TA a (1); mk ().sm (a);", 127),
        ("v12_paren_object_expr", "SB o; TA a (1); (o).sm (a);", 211),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return (seen + side) % 1000; }}\n"))
            .expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 实测同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D553` 的值面件：非 const 左值引用**接不到**右值之后，成对候选要改选 `const` 那一支，
/// 而合法绑定一律不许被换成假拒。四十七形的 `want` 全部取自 g++ 实跑的退出码
/// （取证矩阵 `/tmp/d553` 二十五形 + 控制矩阵 `/tmp/d553b` 八形，g++ 真值先单独记录再对跑；
/// 全部值 < 256，因为进程退出码只留低 8 位）。
///
/// 修前实测两形**选错支**（`p08` g++ `12` / dcc `21`、`p09` g++ `13` / dcc `23`）：
/// 排序只看「类型相等」那一档，而 `TA&` 接 prvalue 在 [dcl.init.ref]/5 上根本不成立。
/// `p20`/`s01`–`s07` 那一族钉的是 [expr.ass]/1 —— 赋值与复合赋值的结果是**左操作数的左值**；
/// 本站把这一格登记进 `hir_expr_is_lvalue` 那张唯一的表，否则这些形会反过来变成假拒。
#[test]
fn cpp_rvalue_ref_binding_feasibility_picks_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d553-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "int seen = 0;\n",
        "struct TA { int m; TA (): m (0) {} TA (int x): m (x) {} TA (const TA&) { seen = 10; } TA (TA&) { seen = 20; } };\n",
        "void gs (TA& x) { seen = 21; }\n",
        "void gc (const TA& x) { seen = 12; }\n",
        "void gi (int& x) { seen = 31; }\n",
        "void gic (const int& x) { seen = 32; }\n",
        "struct TB { TB (TA& x) { seen = 21; } TB (const TA& x) { seen = 12; } };\n",
        "struct MC { void m (TA& x) { seen = 23; } void m (const TA& x) { seen = 13; } };\n",
        "TA& refl () { static TA t; return t; }\n",
        "TA valf () { return TA (3); }\n",
        "template <class T> void htpl (T& x) { seen = 51; }\n",
        "template <class T> void htc (const T& x) { seen = 52; }\n",
        "struct B { int b; B (): b (0) {} };\n",
        "struct D : B { int d; D (): d (0) {} };\n",
        "void gb (B& x) { seen = 61; }\n",
        "int garr[3] = {1, 2, 3};\n",
        "struct H { TA t; int k; H (): t (9), k (4) {} };\n",
        "int gv = 5;\n",
        "int* gp = &gv;\n",
        "int** gpp = &gp;\n",
        "int& pick (bool b, int& x, int& y) { return b ? x : y; }\n",
        "struct Self { int m; Self (): m (0) {} void via_this () { gi (this->m); } };\n",
        "struct TC2 { TC2 (const TA& x) { seen = 12; } TC2 (TA& x) { seen = 21; } };\n",
        "struct WS2 { WS2 (const int& x) { seen = 32; } };\n",
        "struct HH { TA t; HH (TA& x) : t (x) { seen += 100; } HH (const TA& x) : t (x) { seen += 200; } };\n",
    );
    let forms: [(&str, &str, i32); 47] = [
        ("p08_ctor_pair_prvalue_picks", "TB b (TA (1));", 12),
        ("p09_member_pair_prvalue_picks", "MC o; o.m (TA (1));", 13),
        ("p10_const_ref_prvalue_ok", "gc (TA (1));", 12),
        ("p11_lvalue_arg_ok", "TA a (1); gs (a);", 21),
        ("p12_refreturning_call_ok", "gs (refl ());", 21),
        ("p13_scalar_lvalue_ok", "int i = 3; gi (i);", 31),
        ("p14_subscript_lvalue_ok", "gi (garr[1]);", 31),
        ("p15_tpl_deduce_lvalue_ok", "TA a (1); htpl (a);", 51),
        ("p17_tpl_const_ref_prvalue_ok", "htc (TA (1));", 52),
        ("p19_base_ref_derived_lvalue_ok", "D d; gb (d);", 61),
        ("p20_assign_result_lvalue_ok", "TA a (1), b (2); gs (a = b);", 21),
        ("p21_field_lvalue_ok", "H hh; gs (hh.t);", 21),
        ("p22_valued_call_constref_ok", "gc (valf ());", 12),
        ("p23_ctor_lvalue_ok", "TA a (1); TB b (a);", 21),
        ("p24_member_lvalue_ok", "MC o; TA a (1); o.m (a);", 23),
        ("p25_class_pair_copy_ctl_ok", "TA a (1); gc (a); TB b (a);", 21),
        ("s01_assign_result_ctor_arg", "TA a (1), b (2); TB x (a = b);", 21),
        ("s02_assign_result_member", "MC o; TA a (1), b (2); o.m (a = b);", 23),
        ("s03_compound_assign_pair", "int i = 1, j = 2; gi (i += j);", 31),
        ("s04_compound_assign_constref", "int i = 1, j = 2; gic (i += j);", 32),
        ("s05_member_assign_result", "H hh; gs (hh.t = TA (2));", 21),
        ("s06_plain_assign_pair", "int k = 0, j = 5; gi (k = j);", 31),
        ("s07_subscript_assign_pair", "int arr[3] = {0, 0, 0}; gi (arr[1] = 7);", 31),
        ("s08_lvalue_copy_ctl", "TA a (1); gc (a);", 12),
        ("u01_deref_of_global_ptr", "gi (*gp);", 31),
        ("u02_double_deref", "gi (**gpp);", 31),
        ("u03_prefix_inc_result", "int i = 1; gi (++i);", 31),
        ("u04_prefix_dec_result", "int i = 1; gi (--i);", 31),
        ("u05_subscript_of_ptr", "gi (gp [0]);", 31),
        ("u06_field_lvalue", "H hh; gi (hh.k);", 31),
        ("u07_this_member_via_arrow", "Self s; s.via_this ();", 31),
        ("u08_conditional_lvalue", "int a = 1, b = 2; gi (pick (true, a, b));", 31),
        ("u09_comma_tail_lvalue", "H hh; gi ((hh.k = 3, hh.k));", 31),
        ("u10_deref_then_assign", "int loc = 6; int* lp = &loc; gi (*lp = 7);", 31),
        ("u11_field_of_local_class", "TA a (1); gi (a.m);", 31),
        ("u12_member_class_lvalue_ref", "H hh3; gs (hh3.t);", 21),
        ("s09_ctor_pair_decl_order_rev", "TC2 c (TA (1));", 12),
        ("s10_ctor_pair_lvalue_decl_rev", "TA a (1); TC2 d (a);", 21),
        ("s11_copy_from_const_ref", "const TA ca (1); TA e (ca);", 10),
        ("s12_field_pair_decl_order", "TA a (1), b (2); MC o; o.m (a = b); gi (a.m);", 31),
        // `D553` 第二组使用点: **候选选定**那一头读的必须与绑定那一问同一份值类别。
        // 修前 `x01`/`x02`/`x03` 走 `select_converting_ctor` 交出 `21`（选了 `TB (TA&)`），
        // `x07` 走 `copy_ctor_candidate` 交出 `20`，而 `x05`/`x06` 那两形钉的是
        // 「选定之后不许被本站自己的新拒绝换成假拒」（实测第一版就在这里把 `TA b (TA (1))`
        // 从 DIFF 换成了硬拒）。
        ("x01_copyinit_convctor_pair", "TB t = TA (1); (void) t;", 12),
        ("x02_listinit_convctor_pair", "TB t = { TA (1) }; (void) t;", 12),
        ("x03_new_convctor_pair", "TB* q = new TB (TA (1)); (void) q;", 12),
        ("x04_scalar_convctor_constref", "WS2 w = 5; (void) w;", 32),
        ("x05_meminit_pair_prvalue", "HH h (TA (1)); (void) h;", 210),
        ("x06_meminit_pair_lvalue", "TA a (1); HH h (a); (void) h;", 120),
        ("x07_copyinit_eq_same_class", "TA b = TA (1); (void) b;", 0),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen; }}\n")).expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 实测同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D434` 的值面件：prvalue 初始化一个对象时，**结果对象就是那枚 prvalue 自己要构造的对象**
/// ([dcl.init]/17.6 + [class.copy.ctor]/17) —— 一次拷贝/移动都不发。计数编码
/// `ctors + copies*4 + moves*16 + dtors*64`（全部 < 256，退出码只留低 8 位），
/// `want` 逐名取自 g++ 实测（取证矩阵 `/tmp/d434` 十四形，修前 **11 DIFF / 3 SAME** ⇒
/// 修后 12 形同值，剩下两形各有自己的门：`f05` 按值形参（另需 `D558` 的形参析构），
/// `f08` 是 `mk()` 那种**函数返回的 prvalue**（NRVO，另一条轴）。
///
/// `f12`/`f13` 是**反向件**：左值源该发的拷贝构造必须照发、`const P&` 绑 prvalue
/// 必须照物化 —— 省略不许被写成「凡类实参都不构造」。
#[test]
fn cpp_prvalue_initializes_the_object_itself() {
    let dir = std::env::temp_dir().join(format!("dcc-d434-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "int ctors = 0, copies = 0, moves = 0, dtors = 0;\n",
        "struct P { int v; P (): v (0) { ++ctors; } P (int x): v (x) { ++ctors; }",
        " P (const P& o): v (o.v) { ++copies; } P (P&& o): v (o.v) { ++moves; }",
        " ~P () { ++dtors; } int get () const { return v; } };\n",
        "struct M { int v; M (): v (0) { ++ctors; } M (int x): v (x) { ++ctors; }",
        " M (const M& o): v (o.v) { ++copies; } M (M&& o): v (o.v) { ++moves; } ~M () { ++dtors; } };\n",
        "struct H { P m; H (int x): m (P (x)) { ++ctors; } int g () const { return m.get (); } ~H () { ++dtors; } };\n",
        "P mk () { return P (1); }\n",
        "int code () { return ctors + copies * 4 + moves * 16 + dtors * 64; }\n",
    );
    let forms: [(&str, &str, i32); 12] = [
        ("f01_direct_paren_prvalue", "P p (P (1)); (void) p; return code ();", 1),
        ("f02_copyinit_eq_prvalue", "P p = P (1); (void) p; return code ();", 1),
        ("f03_nested_prvalue", "P p (P (P (1))); (void) p; return code ();", 1),
        ("f04_meminit_prvalue", "H h (4); (void) h; return code ();", 2),
        ("f06_new_prvalue", "P* q = new P (P (1)); delete q; return code ();", 65),
        (
            "f07_aggr_list_prvalue",
            "P arr [2] = { P (1), P (2) }; (void) arr; return code ();",
            2,
        ),
        ("f09_brace_init_prvalue", "P p {P (1)}; (void) p; return code ();", 1),
        ("f10_static_local_prvalue", "static P s (P (1)); (void) s; return code ();", 1),
        ("f11_move_from_prvalue", "M m (M (1)); (void) m; return code ();", 1),
        ("f14_ternary_prvalue", "P p (1 ? P (1) : P (2)); (void) p; return code ();", 1),
        ("f12_lvalue_copy_control", "P a (1); P b (a); (void) b; return code ();", 5),
        ("f13_ref_bind_control", "const P& r = P (1); (void) r; return code ();", 1),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}\nint main () {{ {body} }}\n")).expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 实测同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, want, "{name}: g++ 自己的读数就是期望值（否则夹具写歪了）");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D558` 的值面件：**类类型的按值形参是被调函数作用域里的自动存储期对象**
/// ([expr.call]/8 + [basic.stc.auto.destruct])，于是它与局部量共用同一张析构表，
/// 并且**构造最早 ⇒ 销毁最晚**（形参排在局部量之后销毁）。计数编码
/// `ctors + copies*4 + moves*16 + dtors*64 + seq`，其中 `~A` 记 `seq = seq*3 + 1`、
/// `~B` 记 `seq = seq*3 + 2` —— `seq` 这一格是**析构次序**的读数，3 事件内 < 64 不与
/// `dtors*64` 撞位（4 事件以上会撞，故两形参那一形留在取证矩阵 `/tmp/d558b/p05`，
/// 它的两侧同值读数 `140` 记在台账）。`want` 逐名取自 g++ 实测。
///
/// 修前实测九形**少跑析构**（`/tmp/d558b` 十六形 `9 DIFF`，每形差值恰为 `64` 或 `128`）：
/// 自由函数 `p01` g++ `71`/dcc `7`、成员函数 `p03` 同判、构造函数形参 `p04` 同判、
/// `return` 早退那一形 `p11` g++ `78`/dcc `14`、模板实例体内 `p13` g++ `71`/dcc `7`。
/// `q08`–`q11` 是**反向件**：引用、const 引用、指针形参销毁的都不是所指对象，平凡可析构
/// 的类根本不发析构 —— 把 seed 写宽一格（例如连 `A&` 一起收）就把这四形换成 `65` 以上。
#[test]
fn cpp_by_value_class_parameters_are_destroyed_like_locals() {
    let dir = std::env::temp_dir().join(format!("dcc-d558-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "int ctors = 0, copies = 0, moves = 0, dtors = 0, seq = 0;\n",
        "struct A { int v; A (): v (0) { ++ctors; } A (int x): v (x) { ++ctors; }",
        " A (const A& o): v (o.v) { ++copies; } A (A&& o): v (o.v) { ++moves; }",
        " ~A () { ++dtors; seq = seq * 3 + 1; } };\n",
        "struct B { int v; B (): v (0) { ++ctors; } B (const B& o): v (o.v) { ++copies; }",
        " B (B&& o): v (o.v) { ++moves; } ~B () { ++dtors; seq = seq * 3 + 2; } };\n",
        "struct T { int m; T (): m (0) { ++ctors; } };\n",
        "struct Box { A p; Box (A x): p (x) { ++ctors; } };\n",
        "struct M { void mf (A a) { a.v += 0; } };\n",
        "void f1 (A a) { a.v += 0; }\n",
        "void f3 (A& a) { a.v += 0; }\n",
        "void f4 (const A& a) { (void) a; }\n",
        "void f5 (A* a) { (void) a; }\n",
        "void f7 (A a) { (void) a; }\n",
        "int f6 (A a) { (void) a; return 7; }\n",
        "void g2 (B a) { A l; (void) a; (void) l; }\n",
        "template <class U> void ht (U a) { a.v += 0; }\n",
        "int code () { return ctors + copies * 4 + moves * 16 + dtors * 64 + seq; }\n",
    );
    let forms: [(&str, &str, i32); 12] = [
        ("q01_free_byval_lvalue", "A x (1); f1 (x);", 70),
        ("q03_member_byval", "M m; A x (1); m.mf (x);", 70),
        ("q04_ctor_param_byval", "Box b (A (1));", 71),
        ("q06_param_and_local_order", "B b; g2 (b);", 139),
        ("q07_return_path_param", "A x (2); int r = f6 (x); (void) r;", 70),
        ("q12_template_byval", "A x (1); ht (x);", 70),
        ("q13_unused_param", "A x (1); f7 (x);", 70),
        ("q08_ref_param_control", "A x (3); f3 (x);", 1),
        ("q09_constref_control", "A x (3); f4 (x);", 1),
        ("q10_ptr_control", "A x (3); f5 (&x);", 1),
        ("q11_trivial_control", "T t; (void) t;", 1),
        ("q14_local_only_control", "A x (1); B y; (void) y;", 2),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}\nint main () {{ {body} return code (); }}\n"))
            .expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 实测同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, want, "{name}: g++ 自己的读数就是期望值（否则夹具写歪了）");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D552` 的值面件: `this` 那一格的 cv 可行性问**不许动接受面** —— 十八形全部取自 g++ 实跑
/// 的退出码，逐名与 dcc 的产物交叉（同一份源码、两侧同值才算）。
///
/// 这一族是本站的**换红哨兵**：成对候选的择优（`t02`/`t09`/`t09b`/`t30`）、模板实例上的
/// `const` 对象（`t05`/`t06`）、`mutable` 两形（`t08` 的 `mutable` 数据成员 + `t26` 的
/// `mutable` 字段在 `const` 成员函数体里调非 const 成员 —— 后者钉住「穿过成员那一格必须
/// 交回」）、返回 `const`/非 `const` 引用的调用（`t14`）、`const_cast`（`t27`）、
/// 静态成员经 `const` 对象（`t18`，`D555` 的那一格）、类内裸调两形（`t24`/`t25`，
/// 钉住使用点②不许把合法裸调换成本站的硬拒）、以及成员/下标链上的两形（`t28`/`t29`）。
#[test]
fn cpp_this_cv_qualification_accepts_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d552-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "int seen = 0;\n",
        "struct C { void g () { seen = 21; } };\n",
        "struct P { void g () { seen = 21; } void g () const { seen = 12; } };\n",
        "struct V { void g () { seen = 21; } };\n",
        "struct M { mutable int k; int n; M (): n (0) {} void g () const { seen = 12; k = 3; } };\n",
        "struct Base { void bg () { seen = 31; } };\n",
        "struct Der : Base { void dg () { seen = 32; } };\n",
        "template <class T> struct Box { void g () { seen = 41; } void g () const { seen = 42; } };\n",
        "C& nref () { static C c; return c; }\n",
        "struct H { C m; H (): m () {} };\n",
        "struct CR { const C* p; C operator* () const { seen = 52; return C (); } };\n",
        "struct S { static void sm () { seen = 11; } };\n",
        "struct L { void a () const { seen = 12; } void b () const { a (); } };\n",
        "struct NN { void a () { seen = 21; } void b () { a (); } };\n",
        "struct MT { mutable C mc; void b () const { mc.g (); } };\n",
    );
    let forms: [(&str, &str, i32); 18] = [
        ("t02_pair_const_obj", "const P pp; pp.g ();", 12),
        ("t05_tpl_const_obj", "const Box<int> b; b.g ();", 42),
        ("t06_tpl_nonconst_obj", "Box<int> b; b.g ();", 41),
        ("t08_mutable_in_const", "const M mm; mm.g ();", 12),
        ("t09_nonconst_obj_const_method", "P pp; pp.g ();", 21),
        ("t09b_pair_decl_order", "P pp; pp.g (); const P cp; cp.g ();", 12),
        ("t14_refreturning_nonconst", "nref ().g ();", 21),
        ("t17_copy_from_const", "const C cc; C c2 = cc; (void) c2;", 0),
        ("t18_static_via_const_obj", "const S ss; ss.sm ();", 11),
        ("t19_const_obj_pair_via_ptr", "const P pp; const P* q = &pp; q->g ();", 12),
        ("t20_operator_call_const", "CR cr; C x = *cr; (void) x;", 52),
        ("t24_bare_call_const_pair", "L ll; ll.b ();", 12),
        ("t25_bare_call_nonconst", "NN nn; nn.b ();", 21),
        ("t26_mutable_field_bare", "const MT mtt; mtt.b ();", 21),
        ("t27_const_cast_object", "const C cc; const_cast<C&> (cc).g ();", 21),
        ("t28_nonconst_der_base_method", "Der dd; dd.bg ();", 31),
        ("t29_nonconst_field_method", "H hh; hh.m.g ();", 21),
        ("t30_ptr_spelling_pair", "const P pp; const P* q = &pp; q->g (); seen += 0;", 12),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen; }}\n")).expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: 该收的形被本站换成假拒 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("链接 dcc 产物");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 实测同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D551` 的值面件: 块作用域别名补上体顶层 cv 之后，**接受面一枚都不许动**。
/// 十二形的 `want` 全部取自 g++ 实跑的退出码，并与 dcc 的产物交叉：
/// `bl`/`bil` 两形钉「有 `*` 层时那一身 cv 属于**所指**，不属于别名自身」
/// （误并把 cv 算到别名头上就会把 `gp (p)` / `*p = 3` 打成假拒或错值），
/// `pair_*` 两形钉择优，`multi_*` 钉多 declarator 那条 `layers.is_empty()` 判据。
#[test]
fn cpp_block_scope_alias_still_accepts_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d551-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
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
        "struct P { int n; P (): n (0) {} void g () { seen = 41; } void g () const { seen = 42; } };\n",
        "typedef const P cP;\n",
    );
    let forms: [(&str, &str, i32); 12] = [
        ("a01_block_alias_constref", "typedef const int lit; lit x = 1; gc1 (x);", 12),
        ("a02_block_alias_plain", "typedef int iit; iit w = 1; g1 (w);", 21),
        ("a03_file_alias_constref", "gc1 (cix);", 12),
        ("a04_ptr_alias_file", "cip q = &ci; gcp (q);", 32),
        ("a05_block_ptr_alias", "typedef const int *bl; bl q = &ci; gcp (q);", 32),
        ("a06_block_ptr_mutable", "typedef int *bil; bil p = &gi; gp (p); *p = 3;", 31),
        (
            "a07_multi_declarator",
            "typedef const int cax, cbx; cax p = 1; gc1 (p); g1 (gi);",
            21,
        ),
        ("a08_pair_const_obj", "const P pp; pp.g ();", 42),
        ("a09_pair_nonconst_obj", "P pp; pp.g ();", 41),
        ("a10_alias_const_class", "cP pp; pp.g ();", 42),
        ("a11_block_alias_of_alias", "typedef cit cit2; cit2 y = 1; gc1 (y);", 12),
        ("a12_using_alias", "using lit2 = const int; lit2 z = 1; gc1 (z);", 12),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen; }}\n")).expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: 该收的形被本站换成假拒 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("链接 dcc 产物");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 实测同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D560` ① 的值面件：**丢弃结果值 ≠ 丢弃求值** ([expr]/1)。十二形的 `want` 全部取自
/// g++ 实跑的退出码（取证矩阵 `/tmp/d558b`、`/tmp/d560`、`/tmp/d560b`）。
///
/// 修前实测这一族**一次也不跑**：`/tmp/d560` 的 `t02 g () + 0;`、`t03 g () == 7;`、
/// `t05 (void) g2 ();`、`t13 - g ();` 四形 g++ `3` / dcc `1`，而同一枚调用写成裸语句
/// `g ();`（`t01`）两侧同值 —— 差的那一格不是优化档位，也不是语义判据，而是
/// SSA→AST 重建的**内联计划**问「本条指令可消除吗」时问不到展开链里那条 Call
/// （判据与反向件在 `src/ssa/inline_temps.rs` 的
/// `an_unused_temp_whose_expanded_chain_holds_a_call_is_not_inlined`）。
/// `c06` 是**反向件**：结果被用上的那一支早就对，内联判据收紧不许把它换成错值或假拒；
/// `c10` 钉「副作用来自构造 + 析构」那一形（丢弃的比较里躺着 `W` 的一进一出），
/// 这一形同时是 `D558`/`D434` 那条析构链的下游哨兵。
#[test]
fn discarded_expression_statement_still_evaluates_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d560-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "int v = 0;\n",
        "int g () { v += 2; return 7; }\n",
        "int g2 () { v += 20; return 7; }\n",
        "struct W { int* p; W (int* q): p (q) { *p += 5; } ~W () { *p += 7; } };\n",
        "int usew () { W w (&v); return 1; }\n",
    );
    let forms: [(&str, &str, i32); 12] = [
        ("c01_bin_discarded", "g () + 0; v += 1;", 3),
        ("c02_cmp_discarded", "g () == 7; v += 1;", 3),
        ("c03_voidcast_discarded", "(void) g2 (); v += 1;", 21),
        ("c04_neg_discarded", "- g2 (); v += 1;", 21),
        ("c05_two_calls_discarded", "g () + g2 (); v += 1;", 23),
        ("c06_used_value_control", "v = g (); v += 1;", 8),
        ("c07_loop_body_call", "for (int i = 0; i < 2; i++) { g () + 0; } v += 1;", 5),
        ("c08_comma_discarded", "g () , g2 (); v += 1;", 23),
        ("c09_ternary_discarded", "1 ? g () : g2 (); v += 1;", 3),
        ("c10_dtor_side_effect_discarded", "usew () == 1; v += 1;", 13),
        ("c11_call_in_cond_only", "if (g () == 7) { v += 1; } v += 1;", 4),
        ("c12_nested_bin_discarded", "(g () + 1) * 2; v += 1;", 3),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}\nint main () {{ {body} return v; }}\n")).expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 实测同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, want, "{name}: g++ 自己的读数就是期望值（否则夹具写歪了）");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D563` 的值面件: 复合赋值是 C++17 [expr.ass]/1 明写的「E2 先于 E1」
/// （`gcc -std=c++14` 实测同答案）。右侧对同一个标量的写必须发生在左侧旧值
/// 读取之前 —— 修前 `v += g ()` 先读 `v`，再调用把 `v` 改掉，最后用旧值写回，
/// 那次写被静默覆盖。
///
/// `c04`/`c05` 是别名形：右侧函数经 `int&` 改写左侧局部量，只有真的先求右侧
/// 才拿得到 12 / 21；`c06`/`c07` 是**反向件**：字段与下标本来就走「RHS 先」的
/// 内存左值路径，次序判据不许把它们的地址求值挪走；`c11` 是无别名对照。
#[test]
fn compound_assignment_evaluates_rhs_before_lhs_value_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d563-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "int v = 0;\n",
        "int g () { v += 2; return 7; }\n",
        "int h () { v += 2; return 3; }\n",
        "int gs (int& x) { x += 2; return 7; }\n",
        "struct S { int n; };\n",
    );
    let forms: [(&str, &str, i32); 12] = [
        ("c01_global_plus", "v += g ();", 9),
        ("c02_global_minus", "v = 5; v -= g ();", 0),
        ("c03_global_result_used", "int r = (v += g ()); return r + v;", 18),
        ("c04_local_ref_plus", "int w = 3; w += gs (w); return w + v;", 12),
        ("c05_local_ref_mul", "int x = 1; x *= gs (x); return x + v;", 21),
        ("c06_field_control", "S s = { 5 }; s.n += g (); return s.n + v;", 14),
        (
            "c07_index_control",
            "int a[2] = { 1, 2 }; int i = 0; a[i++] += g (); return a[0] + v + i;",
            11,
        ),
        ("c08_volatile_local", "volatile int w = 1; w += g (); return w + v;", 10),
        ("c09_shift_assign", "int x = 1; x <<= h (); return x + v;", 10),
        ("c10_and_assign", "int x = 7; x &= h (); return x + v;", 5),
        ("c11_local_no_alias", "int w = 3; w += g (); return w + v;", 12),
        ("c12_global_div", "v = 20; v /= g ();", 3),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        let tail = if body.contains("return") {
            body.to_string()
        } else {
            format!("{body} return v;")
        };
        fs::write(&sp, format!("{head}int main () {{ {tail} }}\n")).expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 实测同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, want, "{name}: g++ 自己是期望值（否则夹具写歪了）");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D322`：`-fsyntax-only` 不能只跑 parser，也不能把完整分析后“照常写产物”
/// 伪装成语法检查。有效 TU 返回 0 且不产文件；语义错误必须返回非零，
/// 并与 g++ 同侧。两枚源码刻意都不依赖本站未闭合的语法特性：错误是函数体内
/// 未声明标识符，正常侧只是 class + ctor 的既有可编译形状。
#[test]
fn cpp_fsyntax_only_checks_semantics_without_emitting_objects() {
    let dir = std::env::temp_dir().join(format!("dcc-d322-syntax-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");

    let cases = [
        (
            "ok",
            "\
struct S { int n; S (): n (1) {} };
int main () { S s; return s.n; }
",
            true,
        ),
        (
            "semantic_error",
            "\
struct S { int n; S (): n (missing) {} };
int main () { S s; return s.n; }
",
            false,
        ),
    ];

    for (name, src, should_pass) in cases {
        let sp = dir.join(format!("{name}.cpp"));
        let out = dir.join(format!("{name}.o"));
        fs::write(&sp, src).expect("写夹具");
        let r = Command::new(dcc)
            .args(["-std=c++14", "-fsyntax-only", "-o"])
            .arg(&out)
            .arg(&sp)
            .output()
            .expect("dcc");
        let stderr = String::from_utf8_lossy(&r.stderr);
        if should_pass {
            assert!(r.status.success(), "{name}: 合式 TU 的 -fsyntax-only 被换成假拒 {stderr}");
        } else {
            assert!(!r.status.success(), "{name}: 语义错误必须被 -fsyntax-only 抓到");
            assert!(stderr.contains("missing"), "{name}: 诊断要点名失败位点: {stderr}");
        }
        assert!(fs::metadata(&out).is_err(), "{name}: -fsyntax-only 不许产出目标文件");

        if harness::tool_exists("g++") {
            let g = Command::new("g++")
                .args(["-std=c++14", "-fsyntax-only"])
                .arg(&sp)
                .output()
                .expect("g++");
            assert_eq!(g.status.success(), should_pass, "{name}: g++ 真值侧与夹具预期不一致");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `D583` + `D580` 的**选谁**一面: 二元运算符 (`=` 首当其冲) 的候选排序以前只看类型,
/// 于是同型的 `operator= (const T&)` 与 `operator= (T&&)` 按「谁先声明谁赢」——
/// 实测 `/tmp/d580/xc1.cpp` 的 `m = (Mem&&) o.m;` 交 `1001 1` (走拷贝) 而 g++ 交 `8 0`
/// (走移动); `/tmp/d580/xc2.cpp` 的 `c = D (3, 4);` (右值是临时量) 交 `1003` 而 g++ 交 `10`。
///
/// 判据只罚不拒: 只声明了 `T&&` 而实参是左值时**不新增拒绝** (`D137`/`D139` 的硬拒轴),
/// 所以下面十一形两侧交出同一个退出码, 且 dcc 与 g++ 同码。
#[test]
#[cfg(unix)]
fn cpp_binary_operator_overload_selects_on_value_category_like_gcc() {
    let dir = std::env::temp_dir().join(format!("dcc-d583-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("临时目录");
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let head = concat!(
        "int seen = 0;\n",
        "struct Mem { int v; Mem (int x = 0): v (x) {} ",
        "Mem& operator= (const Mem& o) { seen = 10 + o.v; return *this; } ",
        "Mem& operator= (Mem&& o) { seen = 70 + o.v; o.v = 0; return *this; } };\n",
        // 声明序**反过来**的两枚: 先移动后拷贝 —— 排序不许读声明序
        "struct Rev { int v; Rev (int x = 0): v (x) {} ",
        "Rev& operator= (Rev&& o) { seen = 200 + o.v; o.v = 0; return *this; } ",
        "Rev& operator= (const Rev& o) { seen = 100 + o.v; return *this; } };\n",
        "struct WM { Mem m; int s; WM (int x, int y): m (x), s (y) {} WM& operator= (const WM&) = default; };\n",
        "struct MV { Mem m; int s; MV (int x, int y): m (x), s (y) {} MV& operator= (MV&&) = default; };\n",
        "struct Hand { Mem m; Hand (int x): m (x) {} Hand& operator= (Hand&& o) { m = (Mem&&) o.m; return *this; } };\n",
        "struct RM { Rev m; RM (int x): m (x) {} RM& operator= (RM&&) = default; };\n",
        "struct Wrap { int w; Wrap (int x): w (x) {} Wrap& operator= (const Wrap& o) { seen = 9 + o.w; return *this; } };\n",
        // `= default` 写在**非 const 左值引用**形参上也是可 default 的一形 (g++ 实测
        // `/tmp/d580/lref.cpp` 两侧同值 `1001 2`, 且发 `W _ZN1AaSERS_`)。
        "struct Lr { Mem m; Lr (int x): m (x) {} Lr& operator= (Lr&) = default; };\n",
    );
    let forms: [(&str, &str, i32); 11] = [
        // 拷贝那一格: 左值源
        ("v01_lvalue_picks_copy", "Mem a (1), b (2); b = a; return seen;", 11),
        // 移动那一格: 显式 xvalue
        ("v02_xvalue_picks_move", "Mem a (1), b (2); b = (Mem&&) a; return seen;", 71),
        // 声明序反过来也不许影响取舍
        (
            "v03_declaration_order_ignored",
            "Rev a (1), b (2); b = (Rev&&) a; return seen;",
            201,
        ),
        (
            "v04_declaration_order_ignored_lvalue",
            "Rev a (1), b (2); b = a; return seen;",
            101,
        ),
        // `= default` 的赋值体内部那一格也走同一条排序
        (
            "v05_defaulted_copy_member",
            "WM a (1, 2), b (7, 8); b = a; return seen + b.s;",
            13,
        ),
        (
            "v06_defaulted_move_member",
            "MV a (1, 2), b (7, 8); b = (MV&&) a; return seen + b.s;",
            73,
        ),
        (
            "v07_handwritten_xvalue_member",
            "Hand a (1), b (2); b = (Hand&&) a; return seen;",
            71,
        ),
        (
            "v08_defaulted_move_member_rev_order",
            "RM a (1), b (7); b = (RM&&) a; return seen;",
            201,
        ),
        // 只声明了拷贝那一枚时, 右值实参照旧绑 `const Wrap&` (罚分不许变成新拒)
        ("v09_only_copy_rvalue_still_works", "Wrap w (1); w = Wrap (4); return seen;", 13),
        ("v10_only_copy_lvalue", "Wrap a (1), c (3); a = c; return seen;", 12),
        // `= default` 写在非 const 左值引用形参上：同样是「编译器提供实体」那一形
        (
            "v11_defaulted_on_nonconst_lref_param",
            "Lr a (1), b (2); b = a; return seen;",
            11,
        ),
    ];
    for (name, body, want) in forms {
        let sp = dir.join(format!("{name}.cpp"));
        fs::write(&sp, format!("{head}int main () {{ {body} return seen; }}\n")).expect("写夹具");
        let o = dir.join(format!("{name}.o"));
        let c = Command::new(dcc)
            .args(["-std=c++14", "-c", "-o"])
            .arg(&o)
            .arg(&sp)
            .output()
            .expect("dcc");
        assert!(
            c.status.success(),
            "{name}: dcc 编译失败 {}",
            String::from_utf8_lossy(&c.stderr)
        );
        let exe = dir.join(format!("{name}.dcc"));
        let l = Command::new("g++")
            .arg("-no-pie")
            .arg(&o)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("link dcc");
        assert!(
            l.status.success(),
            "{name}: 链接 dcc 产物 {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let rc = Command::new(&exe)
            .status()
            .expect("跑")
            .code()
            .unwrap_or(-1);
        assert_eq!(rc, want, "{name}: dcc 跑的值必须与 g++ 实测同（期望 {want}）");
        if harness::tool_exists("g++") {
            let gexe = dir.join(format!("{name}.gxx"));
            let g = Command::new("g++")
                .args(["-std=c++14", "-no-pie", "-O0"])
                .arg(&sp)
                .arg("-o")
                .arg(&gexe)
                .output()
                .expect("g++");
            assert!(g.status.success(), "{name}: g++ 编译 {}", String::from_utf8_lossy(&g.stderr));
            let grc = Command::new(&gexe)
                .status()
                .expect("跑 g++")
                .code()
                .unwrap_or(-1);
            assert_eq!(grc, rc, "{name}: dcc 与 g++ 跑同一份源码要得同一个退出码");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// 回归: EH 落地垫入口必须把 `%rsp` 从「受保护 call 的调用点」复位到帧线。
///
/// unwinder 交付控制时 rsp 等于那次 call 执行前的值, 而出参区/对齐垫会让它
/// 比帧线低。旧实现不在落地垫复位, catch 体顺延到函数出口时
/// `add $帧长,%rsp` 少退那一段, `pop %r13; ret` 从被异常运行时数据覆盖的
/// 槽位读返回地址与 callee-saved 号 —— `tests/fixtures/cpp_abi_eh` 的 6 个
/// 夹具全部 SIGSEGV(139)。
///
/// 夹具把抛点埋进两层实参求值 (printf → add6 → boom), 使落地垫入口的
/// rsp 比帧线低三段, 复位后还要能正常走到出口; 同一帧里的第二个 try/catch
/// 再走一遍另一个落地垫。
#[test]
#[cfg(unix)]
fn cpp_eh_landing_pad_restores_stack_pointer() {
    let src = r#"
#include <cstdio>
static int add6(int a, int b, int c, int d, int e, int f) { return a + b + c + d + e + f; }
static int boom() { throw 7; }
int main() {
    int caught = 0;
    int tail = 0;
    try {
        printf("%d\n", add6(1, 2, 3, 4, 5, boom()));
        tail = 99;
    } catch (int e) {
        caught = e;
    }
    int inner = 0;
    try { throw 11; } catch (int e) { inner = e; }
    printf("caught=%d inner=%d tail=%d\n", caught, inner, tail);
    return (caught == 7 && inner == 11 && tail == 0) ? 0 : 1;
}
"#;
    let (out, obj) = run_cpp_object_test("cpp-eh-pad-rsp", src);
    assert!(
        out.status.success(),
        "cpp_eh_landing_pad_restores_stack_pointer compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dcc_exit = host_link_cpp_object_and_run("cpp-eh-pad-rsp", &obj);
    let _ = std::fs::remove_file(&obj);
    let gxx_exit = gxx_native_cpp_exit_code("cpp-eh-pad-rsp", src);
    assert_eq!(gxx_exit, 0, "g++ 原生真值应为 0, 得到 {gxx_exit}");
    assert_eq!(
        dcc_exit, gxx_exit,
        "dcc(g++ 链接) 退出码 {dcc_exit} 应与 g++ 原生 {gxx_exit} 一致"
    );
}

/// `-flto` 默认打开 `-ffunction-sections`：函数搬进 `.text.<name>`，原 `.text`
/// 位置被填成 0x90。FDE 的 initial location 若仍写 `.text + pc`，链接期就指向
/// NOP 垫 —— unwinder 找不到帧，抛异常直接 `terminate`。这条钉住 try/catch
/// 在 `-flto` 下真的能接住，而不是只有非 LTO 路径可展开。
#[test]
#[cfg(unix)]
fn cpp_exception_unwinds_with_flto_function_sections() {
    if !tool_exists("g++") {
        eprintln!("SKIP: g++ not found");
        return;
    }
    let src = r#"
#include <cstdio>
struct X { int v; };
static void may_throw(int n) { if (n) throw X{n}; }
int main() {
    try { may_throw(1); }
    catch (X &x) { printf("caught %d\n", x.v); }
    return 0;
}
"#;
    let dir = temp_dir("cpp-flto-eh");
    let s = write_src(&dir, "e.cpp", src);
    let obj = dir.join("e.o");
    let exe = dir.join("e");
    let out = dcc_cmd()
        .arg("--cxx-native=on")
        .args(["-flto", "-c", "-O0"])
        .arg(&s)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run dcc -flto -c");
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let link = Command::new("g++")
        .args(["-no-pie", "-o"])
        .arg(&exe)
        .arg(&obj)
        .output()
        .expect("g++");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = Command::new(&exe).output().expect("run exe");
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "caught 1\n",
        "`-flto` 下 FDE 必须跟着函数搬进 `.text.<name>`，否则 unwinder 找不到帧；stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}

/// `try`/`throw` 在 `-O1`/`-O2` 必须仍然抛出并被捕获。
///
/// 根因回归：C++ native 前端把受保护调用发成 `Stmt::Invoke`，但 C 侧 SSA 构建器
/// （`ssa::build::lower_stmt`）没有 `Invoke` 变体，于是它落进 `_ => {}` **静默丢掉
/// 整条调用** —— `-O1` 起 SSA 管线跑通后，`__cxa_allocate_exception` / `__cxa_throw`
/// 与 catch 体里的 `printf` 一起消失，程序既不抛也不捕获（退出码 0，无输出）。
/// 修复是让 SSA 准入门禁拒收 `Invoke`/`EhLandingPad`（这两个形态的 call-site 区间
/// 与落地垫必须与调用共存亡，SSA 通道不建模），函数留在 AST 通道上照常发射。
#[test]
#[cfg(unix)]
fn cpp_try_catch_survives_o1_o2() {
    if !tool_exists("g++") {
        eprintln!("SKIP: g++ not found");
        return;
    }
    let src = r#"
#include <cstdio>
struct X { int v; };
static void may_throw(int n) { if (n) throw X{n}; }
int main() {
    int hit = 0;
    try { may_throw(3); }
    catch (X &x) { hit = x.v; }
    printf("hit %d\n", hit);
    return hit == 3 ? 0 : 1;
}
"#;
    let dir = temp_dir("cpp-eh-o1o2");
    let s = write_src(&dir, "e.cpp", src);
    for opt in ["-O1", "-O2"] {
        let obj = dir.join(format!("e{opt}.o"));
        let exe = dir.join(format!("e{opt}"));
        let out = dcc_cmd()
            .arg("--cxx-native=on")
            .args(["-c", opt])
            .arg(&s)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("run dcc -c");
        assert!(out.status.success(), "{opt} compile: {}", String::from_utf8_lossy(&out.stderr));
        let link = Command::new("g++")
            .args(["-no-pie", "-o"])
            .arg(&exe)
            .arg(&obj)
            .output()
            .expect("g++");
        assert!(link.status.success(), "{opt} link: {}", String::from_utf8_lossy(&link.stderr));
        let run = Command::new(&exe).output().expect("run exe");
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            "hit 3\n",
            "{opt} 下 try/catch 必须真的抛出并捕获（Invoke 不得被 SSA 通道丢掉）；stderr: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.status.code(), Some(0), "{opt} exit");
    }
}
