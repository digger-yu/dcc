// 缺陷 D101：仅**前置声明**、尚未定义的类模板做 template-id typedef
// （`template<typename> class opt_mode;` + `typedef opt_mode<scalar_mode> opt_scalar_mode;`）
// 时，parser 把类模板的前向声明编码成自指占位 `Typedef{target:Class(X), name:X}`，
// `parse_template_decl` 又把它误登记进 `alias_templates`；使用点 `X<int>` 于是被
// `expand_alias_type` 就地代入目标 `Class(X)`，把 `<int>` 实参**整段抹掉、塌成裸基名**
// ——`X<int>` 与 `X<long>` 变成同一个类型（静默错类型身份），且裸名 `X` 从未登记为类，
// 最终 `unknown class type: opt_mode`。GCC 真实形状：`gcc/common/target-hooks-macros.h` /
// `gcc/coretypes.h:64-65` 先 `template<typename> class opt_mode;` 前置声明 + template-id
// typedef，定义迟在 `gcc/machmode.h:262`；generator 探针 34 个翻译单元里 24 个堵在此。
// 修复（保留 specialization 身份，绝不塌成裸基名）：① `register_alias_template` 用
// 「自指判据 target==Class(name)」精确识别前向声明占位、不再登记为别名模板；
// ② `TemplateRegistry::fwd_class_templates` 记下「已知是类模板」的裸名；
// ③ sema `convert_type` 的 Template 臂对未实例化的已知前置类模板特化，按
// `instantiated_class_name` 登记成**不完整类**（不同实参→不同实例名→不同 ClassId）。
//
// 本夹具走完全确定的子集（g++ 为有效 oracle）：
// ① 仅前置声明、从不定义的类模板做 typedef + 取其指针（合法，不完整类型不要求大小）；
// ② 非塌缩身份锁：仅靠特化实参（`mode<int>*` vs `mode<long>*`）区分的重载必须命中不同
//    分支——塌缩后两者签名相同会重复定义/选错支，这是静默错值的最敏感边界；
// ③ 先前置声明 + template-id typedef、之后再给定义（machmode.h 补定义的真实时序），
//    特化可按值实例化、typedef 名与直接特化指向同一类型。所有输出值为固定、可逐行核对。
#include <cstdio>

// (A) 前置声明, 本 TU 从不定义 (真实 coretypes.h 形状)。
template <typename T> struct mode;

// (B) 非塌缩身份锁: 两个重载只差特化实参, 塌缩即重复定义。
static int pick(mode<int> *) { return 11; }
static int pick(mode<long> *) { return 22; }

// typedef 到不完整特化 (合法): 指针语境不要求完整类型。
typedef mode<int> mi_t;
typedef mode<long> ml_t;

// (C) 先前置声明 + template-id typedef, 之后才给定义。
template <typename T> struct box;
typedef box<int> bi_t;
template <typename T> struct box { T v; };

int main() {
    mi_t *ip = 0;
    ml_t *lp = 0;
    int s1 = pick(ip);   // 必须命中 mode<int> 分支 = 11
    int s2 = pick(lp);   // 必须命中 mode<long> 分支 = 22

    box<int> x;
    x.v = 7;             // 定义后可按值实例化
    bi_t *p = &x;        // typedef 名指向同一特化
    int s3 = p->v;       // 7

    printf("s1=%d\n", s1);
    printf("s2=%d\n", s2);
    printf("s3=%d\n", s3);
    return (s1 == 11 && s2 == 22 && s3 == 7) ? 0 : 1;
}
