// D365: 限定链**首段**是一枚摊平后的嵌套实例名时, 表达式位置找不到那一格。
//
// 语料现场 (`gcc/genattr.cc` 等 9 枚): `hash_table<Entry, …>::~hash_table` 体里的
// `Entry::remove (…)`, 其中 `Entry` = `hash_map<…>::hash_entry` 已被 native 按 `D301` 摊成
// `__dcc_template_hash_map_…_hash_entry`。那枚符号登记在**包围类的类作用域**里, 而合成实例体
// 的词法作用域是全局 —— 逐段查找 (sema 的 `lookup_qualifier_segment`) 与作用域链、全局桶两头
// 都看不见它, 于是报 `'…' not found in qualified name`。类型位置早就有这条按名回退
// (`resolve_class_symbol`), 表达式位置缺同一格。
//
// 读数取在**析构真的跑了**这一件事上: `bump` 把结果写进全局 `g`, 若内层块退出时那个
// `E::bump (e.k)` 没被执行 (或压根没编出来), `g != 42` ⇒ 退出码非 0。
int g;

template <typename X>
class HM {
   public:
    struct ent {
        X k;
        static int bump(int v) {
            g = v + 1;
            return g;
        }
    };
};

template <typename E>
class HT {
   public:
    E e;
    ~HT() { e.k = E::bump(e.k); }
};

int main() {
    {
        HT<HM<int>::ent> t;
        t.e.k = 41;
    }
    return g == 42 ? 0 : 1;
}
