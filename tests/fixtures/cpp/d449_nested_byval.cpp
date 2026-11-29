// D449: 一枚实例的**嵌套类**被另一枚实例按值吃掉。
//
// 形状 (GCC `hash_map<K, V>::hash_entry` 的最小形): `hashmap<K, V>` 的类体里定义
// `struct entry`, 同时按值持有一枚 `table_of<entry>`。于是
//   - `table_of<entry>` 的字段 `first`/`second` 要求 `entry` 完整, 而 `entry` 要由
//     包围它的 `hashmap<K, V>` 的类体产出;
//   - `hashmap<K, V>` 自己的字段 `bucket` 又要求 `table_of<entry>` 完整。
// dcc 的 native 层把两枚特化都发成**顶层合成类**, 落位下标由依赖拓扑排序决定, 线性
// 声明流排不出这个序 —— 修前两个方向各撞一堵 (台账 D449)。
//
// 读数故意取在**字段偏移**上 (`key`/`val`/`flag`/`slot` 混宽度, 按值数组两个 entry):
// 尺寸若被猜错, 这里会读到邻居的字节, 退出码就不为 0 (红线: 不许静默错布局)。
template <typename T>
int trivial_dtor() {
    return __has_trivial_destructor(T);
}

template <typename E>
struct table_of {
    E first;
    E second;
    int depth;
};

template <typename K, typename V>
class hashmap {
   public:
    struct entry {
        K key;
        V val;
        char flag;
        unsigned short slot;
    };
    table_of<entry> bucket;
    int put(const K& k, const V& v) {
        bucket.first.key = k;
        bucket.first.val = v;
        bucket.first.flag = 'x';
        bucket.first.slot = 7;
        return bucket.second.slot;
    }
};

int main() {
    hashmap<int, long*> h;
    h.bucket.second.key = 3;
    h.bucket.second.val = 0;
    h.bucket.second.flag = 0;
    h.bucket.second.slot = 41;
    long* p = reinterpret_cast<long*>(2);
    int r = h.put(11, p);
    // 11*100 + ('x'==flag ? 5 : 0) + slot(7) = 1112 —— 三个读数分处 entry 的三个字段,
    // 任一字段排版错位都会让它不等于 1112。
    int got = h.bucket.first.key * 100 + (h.bucket.first.flag == 'x' ? 5 : 0) +
              h.bucket.first.slot;
    int triv = trivial_dtor<hashmap<int, long*> >();
    return (got == 1112 && r == 41 && triv == 1) ? 0 : 1;
}
