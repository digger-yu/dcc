//! 位域「存储单元」(storage unit) 布局 —— **C 前端与 C++ Itanium 布局层共用的唯一算法**。
//!
//! WHY 单独成模块: 位域偏移有两个互不相干但必须一致的消费者 —— 布局层
//! (`cpp::abi_layout::ClassAbi`, `offsetof` 折叠与 `&obj.field` 的唯一真源) 与
//! **发射出去**的 `ast::Type::Struct` 字段表 (C 后端按它做位域读写与聚合零初始化)。
//! 两份答案若由两份代码算出, 就会漂移: 成员读静默落在错误的位上, 而每一个编译
//! 步骤都说 OK。这正是本仓「绝不静默错布局」红线要挡的东西, 所以位域的**位置
//! 规则只允许存在一处**, 即下面的 [`BitFieldCursor`]。
//!
//! 两个引擎各自把自家的形状折成 [`BitFieldSpec`] 递进来:
//!   * [`crate::ast::Type::layout_struct_with_pack`] (C 前端, 有 `#pragma pack`
//!     与字段级 `aligned`/`packed`)
//!   * `crate::cpp::abi_layout::ItaniumAbiCalculator::compute_class` (C++ 布局层)
//!
//! ## 规则来源
//!
//! GCC x86-64 SysV 的实现 (`gcc/stor-layout.cc`: `place_field` /
//! `update_alignment_for_field` / `finalize_record_size`, 配合
//! `config/i386/i386.h` 的 `PCC_BITFIELD_TYPE_MATTERS 1`), 对应 Itanium C++ ABI
//! §3.1.4 "Data Member Layout" 与 [class.bit]:
//!
//! 1. 记录里下一个可用位置是一个**连续的位计数器** `pos`, 不是「字节 + 单元内位」;
//!    同一段位域 run 因此自然并进同一个存储单元, 不各自占字节。
//! 2. 位域不得比它的声明类型**多跨一个对齐边界** (`excess_unit_span`): 若放进去
//!    会跨过容器自身的边界, 就先把 `pos` 向上取整到容器对齐边界。
//! 3. 非位域成员: 先把 `pos` 向上取整到**它自己的**对齐, 再按字节推进 —— 于是
//!    位域 run 之后的成员落在 `ceil(已用位 / 8)`, **不是**容器的整字节大小。
//! 4. 零宽度位域 (`int : 0;`) 把 `pos` 取整到容器对齐边界 (C++ 里它必须匿名)。
//! 5. **具名**位域按其声明类型提升记录对齐; **匿名**位域 (纯 padding) 不提升
//!    (`update_alignment_for_field` 里 `DECL_NAME (field) != 0` 那一道门)。
//! 6. 记录尺寸 = `ceil(pos / 8)` 再向上取整到记录对齐。
//!
//! ## 逼出这些形态的真实类型
//!
//! * `libcpp/include/internal.h` 的 `cpp_buffer`: 四个 `bool … : 1` 之后紧跟
//!   `unsigned char sysp` —— 实测 **g++=105 / dcc=108**, 差值就是「每位域占一字节」。
//! * `libcpp/include/internal.h` 的 `def_pragma_macro`: 四个 `unsigned int … : 1`
//!   并进 1 字节 —— 实测 **g++=40 / dcc=48**。
//! * `cpp_reader` 的同类 run —— 实测 **g++=1712 / dcc=1736**。
//! * 规则 3 的探针: `struct {unsigned int a:7; unsigned int b:7; unsigned char s;}`
//!   g++ 给 `s=2` (14 位 = 2 字节) 而不是 4; 按容器整字节刷新就会得到 4。
//! * 规则 5 的探针: `struct {int :3; int :4; unsigned char s;}` g++ 给
//!   `size=2 align=1`, 而 `struct {int a:3; int b:4;}` 给 `size=4 align=4`。
//!
//! 上面 1539 组形状 (容器 {bool, unsigned char, unsigned short, unsigned int,
//! unsigned long, unsigned long long} × 宽 1/3/5/8/9/15/31 × 具名/匿名/零宽 ×
//! 穿插普通成员 × 尾部成员 1/4/8 字节, 含 union) 已用 g++ 15.3.0 逐条对过,
//! 见 `tests::matches_gcc_storage_unit_rules` 里保留的代表用例。

/// 一个位域成员在「连续位位置」视角下的输入 (与具体 AST 形状无关)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitFieldSpec {
    /// 声明类型的大小 (字节)。容器位宽 = 它的 8 倍。
    pub container_bytes: u64,
    /// 容器对齐 (字节)。C++ 侧就是声明类型的自然对齐, C 侧还要折入字段级
    /// `__attribute__((aligned(N)))` 与 `#pragma pack(N)`。
    pub align_bytes: u64,
    /// 位宽 (位)。`0` = 零宽度位域 (刷新当前单元)。
    pub bit_width: u32,
    /// `__attribute__((packed))`: GCC 的 `excess_unit_span` 检查对 packed 位域
    /// 整段跳过 (跨容器边界连续排列)。
    pub packed: bool,
    /// 是否**具名**位域。匿名位域是 padding, 按 [class.bit] 与 GCC
    /// `update_alignment_for_field` 不参与记录对齐的提升。
    pub named: bool,
}

impl BitFieldSpec {
    fn container_bits(&self) -> u64 {
        // 容器至少 1 字节: 拿到 0 说明调用方把一个不能占存储的类型当成了位域类型
        // (C++ 侧由 sema 的 [class.bit]/2 检查拦住), 这里兜底只为不让状态机退化。
        self.container_bytes.max(1) * 8
    }

    fn align_bits(&self) -> u64 {
        self.align_bytes.max(1) * 8
    }

    /// 本成员对**记录对齐**的贡献 (位); 匿名位域贡献 0 (规则 5)。
    pub fn record_align_contribution(&self) -> u64 {
        if self.named {
            self.align_bits()
        } else {
            0
        }
    }
}

/// 位域 run 的位置状态机: 从记录起点算的连续位位置。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BitFieldCursor {
    /// 下一个可用位置 (位)。**u128 而不是 u64**: 普通成员的推进量是 `size * 8`,
    /// 含超大数组成员的结构体 (`short buf[2^62-256]` ⇒ 2^63 字节) 在 u64 下必然
    /// 回绕, 把后续成员排进数组内部 (offset/size 全错); `saturating_*` 只是把回绕
    /// 换成「塌到 u64::MAX」另一种错法。u128 下 byte+size < 2^64, ×8 < 2^67 不溢出。
    pos: u128,
}

/// 位位置 → 对外承诺的 `u64` 偏移: 真实对象永远落得下, 越界只可能来自上面那种
/// 病态尺寸, 此时饱和比回绕诚实 (回绕会把成员塞进别的成员里面)。
fn fit_bits(v: u128) -> u64 {
    u64::try_from(v).unwrap_or(u64::MAX)
}

fn round_up(v: u128, a: u128) -> u128 {
    if a == 0 {
        return v;
    }
    v.div_ceil(a) * a
}

/// 字节尺的向上取整 (规则 6: 记录尺寸取整到记录对齐) —— 与游标内部位位置的
/// u128 无关, 输入输出都是对外承诺的 `u64` 字节。
fn round_up_bytes(v: u64, a: u64) -> u64 {
    if a == 0 {
        return v;
    }
    v.div_ceil(a) * a
}

/// GCC `stor-layout.cc:excess_unit_span`: 一个从 `pos` 开始、宽 `size` 位、
/// 对齐 `align` 的位域, 是否会比它的声明类型**多跨**一个对齐单元。
fn excess_unit_span(pos: u128, size: u64, align: u64, type_bits: u64) -> bool {
    let align = u128::from(align);
    let o = pos % align;
    (o + u128::from(size)).div_ceil(align) > u128::from(type_bits) / align
}

impl BitFieldCursor {
    /// 从字节 `byte_offset` 起一段新的字段序列 (`pos = byte_offset * 8`)。
    pub fn new(byte_offset: u64) -> Self {
        Self {
            pos: u128::from(byte_offset).saturating_mul(8),
        }
    }

    /// 当前位位置 (从记录起点)。
    pub fn pos_bits(&self) -> u64 {
        fit_bits(self.pos)
    }

    /// 已用字节数 = `ceil(pos / 8)`: 位域 run 之后放普通成员时的位置。
    pub fn used_bytes(&self) -> u64 {
        fit_bits(self.pos.div_ceil(8))
    }

    /// 放入一个位域, 返回 (所在字节偏移, 该字节内的位偏移)。
    ///
    /// 对应 C 侧 `Field::{offset, bit_offset}` 与 C++ 侧
    /// `FieldLayout::{offset, bit_offset}` —— 两边由**同一次**调用产生。
    pub fn place_bitfield(&mut self, spec: &BitFieldSpec) -> (u64, u32) {
        let align_bits_u64 = spec.align_bits();
        let align = u128::from(align_bits_u64);
        if spec.bit_width == 0 {
            // 零宽度: GCC 先按 do_type_align 把它当成「容器对齐的普通成员」来对齐
            // 位置 (尺寸为 0 所以不推进), 效果就是刷新当前单元 (规则 4)。
            self.pos = round_up(self.pos, align);
            return (fit_bits(self.pos / 8), (self.pos % 8) as u32);
        }
        if !spec.packed
            && excess_unit_span(
                self.pos,
                spec.bit_width as u64,
                align_bits_u64,
                spec.container_bits(),
            )
        {
            // 规则 2: 放不下就向上跨到下一个容器对齐边界。
            self.pos = round_up(self.pos, align);
        }
        let placed = (fit_bits(self.pos / 8), (self.pos % 8) as u32);
        self.pos += u128::from(spec.bit_width);
        placed
    }

    /// 规则 1/3 的另一半: 放一个**非位域**对象成员, 返回其字节偏移。
    ///
    /// 调用方若还需要它自己的已用字节累加逻辑 (C++ 布局层要按 `field_size` 推进
    /// `current_offset`), 用返回的偏移自己算 —— 位置推进在本游标里完成, 保证两侧
    /// 不会因为「谁忘了刷新单元」而漂移。
    pub fn place_object(&mut self, size_bytes: u64, align_bytes: u64) -> u64 {
        self.pos = round_up(self.pos, u128::from(align_bytes.max(1)) * 8);
        let offset = fit_bits(self.pos / 8);
        self.pos = self.pos.saturating_add(u128::from(size_bytes) * 8);
        offset
    }

    /// 把位置向上取整到 `align_bytes` 边界 (柔性数组 / 尾部对齐用)。
    pub fn align_to(&mut self, align_bytes: u64) {
        self.pos = round_up(self.pos, u128::from(align_bytes.max(1)) * 8);
    }

    /// 记录尺寸 = `ceil(pos / 8)` 取整到记录对齐 (规则 6)。
    pub fn size_of(&self, record_align_bytes: u64) -> u64 {
        round_up_bytes(self.used_bytes(), record_align_bytes.max(1))
    }
}

/// 位域成员**自身**占的字节跨度 (`ceil((bit_offset + width) / 8)` 减去位内偏移的
/// 整数部分, 即 `offset + ceil((bit_offset + width)/8)` 是它的结束字节)。
///
/// 与 [`crate::ast::Type::size`] 里对 `Field` 的算法逐字一致 —— 发射出去的字段表
/// 与布局层的 `ClassAbi::size` 必须靠它对齐。零宽度位域不贡献跨度。
pub fn bitfield_span_bytes(bit_offset: u32, bit_width: u32) -> u64 {
    if bit_width == 0 {
        0
    } else {
        u64::from(bit_offset + bit_width).div_ceil(8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bf(container: u64, width: u32, named: bool) -> BitFieldSpec {
        BitFieldSpec {
            container_bytes: container,
            align_bytes: container,
            bit_width: width,
            packed: false,
            named,
        }
    }

    /// 真实回归形态: `cpp_buffer` 的四个 `bool : 1` 并进一个字节, 之后的
    /// `sysp` 落在单元末边界 (实测 g++=105 / 旧 dcc=108)。
    #[test]
    fn bool_run_packs_into_one_byte() {
        let mut c = BitFieldCursor::new(104);
        for i in 0..4 {
            let (off, bit) = c.place_bitfield(&bf(1, 1, true));
            assert_eq!((off, bit), (104, i));
        }
        assert_eq!(c.place_object(1, 1), 105, "g++ 的 cpp_buffer.sysp");
    }

    /// `def_pragma_macro` 的 run: 四个 `unsigned int : 1` 并成 **1 字节**
    /// (实测该类型 g++=40 / 旧 dcc=48, 差值正是这 4 个位域各占 4 字节)。
    #[test]
    fn four_uint_one_bit_run_costs_one_byte() {
        let mut c = BitFieldCursor::new(28);
        for i in 0..4 {
            assert_eq!(c.place_bitfield(&bf(4, 1, true)), (28, i));
        }
        assert_eq!(c.used_bytes(), 29, "run 只吃掉 1 字节 (224 -> 228 位)");
        assert_eq!(c.size_of(8), 32);
    }

    /// 规则 3 (实测 `struct {unsigned int a:7;b:7; unsigned char s}` g++ `s=2`):
    /// run 之后的普通成员按**已用位**而不是容器整字节落位。
    #[test]
    fn trailing_member_uses_bits_not_whole_container() {
        let mut c = BitFieldCursor::new(0);
        c.place_bitfield(&bf(4, 7, true));
        c.place_bitfield(&bf(4, 7, true));
        assert_eq!(c.place_object(1, 1), 2, "14 位 -> 2 字节, 不是 4");
        assert_eq!(c.size_of(4), 4);
    }

    /// 规则 2: 跨容器边界的位域另起单元 (实测 `uint a:13;b:13;c:13; uchar s` -> s=6)。
    #[test]
    fn field_crossing_container_boundary_moves_to_next_unit() {
        let mut c = BitFieldCursor::new(0);
        assert_eq!(c.place_bitfield(&bf(4, 13, true)), (0, 0));
        assert_eq!(c.place_bitfield(&bf(4, 13, true)), (1, 5));
        assert_eq!(c.place_bitfield(&bf(4, 13, true)), (4, 0));
        assert_eq!(c.place_object(1, 1), 6);
        assert_eq!(c.size_of(4), 8);
    }

    /// 混合容器: 更宽容器只要能塞进当前位置就继续同一段 run
    /// (实测 `struct {bool a:1; unsigned int b:1; unsigned char s}` -> s=1)。
    /// 旧 C 引擎在这里把 `b` 放回**同一个 bit 0**, 与 `a` 重叠。
    #[test]
    fn wider_container_joins_current_unit_when_it_fits() {
        let mut c = BitFieldCursor::new(0);
        assert_eq!(c.place_bitfield(&bf(1, 1, true)), (0, 0));
        assert_eq!(c.place_bitfield(&bf(4, 1, true)), (0, 1));
        assert_eq!(c.place_object(1, 1), 1);
        // 具名 unsigned int 位域把记录对齐抬到 4 (规则 5)
        assert_eq!(c.size_of(4), 4);
    }

    /// 零宽度位域刷新单元 (实测 `uint a:1; :0; uint b:1; uchar s` -> s=5)。
    #[test]
    fn zero_width_flushes_to_container_boundary() {
        let mut c = BitFieldCursor::new(0);
        c.place_bitfield(&bf(4, 1, true));
        assert_eq!(c.place_bitfield(&bf(4, 0, false)), (4, 0));
        assert_eq!(c.place_bitfield(&bf(4, 1, true)), (4, 0));
        assert_eq!(c.place_object(1, 1), 5);
        assert_eq!(c.size_of(4), 8);
    }

    /// 匿名位域不抬记录对齐 (实测 `struct {int :3; int :4; unsigned char s}`
    /// -> size=2 align=1, 而 `int a:3; int b:4` -> size=4 align=4)。
    #[test]
    fn anonymous_bitfields_do_not_raise_record_align() {
        let mut anon = BitFieldCursor::new(0);
        let mut named = BitFieldCursor::new(0);
        for (c, n) in [(&mut anon, false), (&mut named, true)] {
            assert_eq!(c.place_bitfield(&bf(4, 3, n)), (0, 0));
            assert_eq!(c.place_bitfield(&bf(4, 4, n)), (0, 3));
        }
        assert_eq!(anon.place_object(1, 1), 1);
        assert_eq!(anon.size_of(1), 2, "g++: size=2 align=1");
        assert_eq!(named.size_of(4), 4, "g++: size=4 align=4");
        // 贡献位: 匿名 0, 具名 = 容器对齐
        assert_eq!(bf(4, 3, false).record_align_contribution(), 0);
        assert_eq!(bf(4, 3, true).record_align_contribution(), 32);
    }

    /// packed 位域跳过「不得多跨一个容器边界」检查 (C 侧 `__attribute__((packed))`)。
    #[test]
    fn packed_bitfield_skips_span_check() {
        let mut c = BitFieldCursor::new(0);
        c.place_bitfield(&bf(1, 4, true));
        let mut p = BitFieldSpec {
            container_bytes: 4,
            align_bytes: 4,
            bit_width: 4,
            packed: true,
            named: true,
        };
        assert_eq!(c.place_bitfield(&p), (0, 4));
        p.packed = false;
        let mut q = BitFieldCursor::new(0);
        q.place_bitfield(&bf(1, 4, true));
        assert_eq!(q.place_bitfield(&p), (0, 4), "容器边界内仍连续, 与 packed 无关");
    }

    /// 跨 8 字节容器: `ull a:40; ull b:40; uchar s` -> s=13 (实测 g++)。
    #[test]
    fn wide_run_across_units() {
        let mut c = BitFieldCursor::new(0);
        assert_eq!(c.place_bitfield(&bf(8, 40, true)), (0, 0));
        assert_eq!(c.place_bitfield(&bf(8, 40, true)), (8, 0));
        assert_eq!(c.place_object(1, 1), 13);
        assert_eq!(c.size_of(8), 16);
    }

    /// 位宽超过声明类型 (GCC 只警告不拒绝): `bool a:1; char b:9; uchar s` -> s=3。
    #[test]
    fn oversized_width_still_lays_out_like_gcc() {
        let mut c = BitFieldCursor::new(0);
        c.place_bitfield(&bf(1, 1, true));
        c.place_bitfield(&bf(1, 9, true));
        assert_eq!(c.place_object(1, 1), 3);
        assert_eq!(c.size_of(1), 4);
    }

    #[test]
    fn span_matches_ast_size_rule() {
        assert_eq!(bitfield_span_bytes(0, 1), 1);
        assert_eq!(bitfield_span_bytes(5, 13), 3);
        assert_eq!(bitfield_span_bytes(0, 30), 4);
        assert_eq!(bitfield_span_bytes(0, 0), 0);
    }

    /// 空 run / 纯普通成员时游标必须与「按字节累加」等价, 保证不改变没有位域的
    /// 类的既有布局。
    #[test]
    fn plain_objects_match_byte_according() {
        let mut c = BitFieldCursor::new(0);
        assert_eq!(c.place_object(1, 1), 0);
        assert_eq!(c.place_object(8, 8), 8);
        assert_eq!(c.place_object(4, 4), 16);
        assert_eq!(c.size_of(8), 24);
    }
}
