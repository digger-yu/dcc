// 第 16 轮: [expr.cond]/3 + [dcl.init.ref]/5 的物化那一半。
//
// 形状一 (条件式公共类型是类, 另一臂是枚举值): `f ? mode (mode::INT) : m.k` ——
// `m.k` 按转换构造 `mode (kind)` 变成 `mode` 的临时量。修前这一臂原样留着枚枚举,
// 条件式记账成类而分支是枚举: 取址 / 引用绑定整条路在降级层断在
// `AddressOf(Conditional)` 上 (`address of non-addressable object`,
// 真源 `gcc/genrecog.cc` 的 `… ? <类值调用> : <枚举值>`)。
//
// 形状二 (标量 prvalue 绑到 const 引用形参): `const int &r = -x;` 与
// `sum_ref (-3, 4)` —— 标准要求先物化临时量再把引用绑上去。修前
// `AddressOf(UnaryOp Minus)` 落 `address of non-addressable object`。

struct mode
{
  enum kind
  {
    INT,
    CODE
  };
  kind k;
  mode () { k = INT; }
  mode (kind k_) { k = k_; }
};

static int encode (mode m) { return m.k == mode::CODE ? 20 : 10; }

static int from_enum (bool f)
{
  mode m (mode::CODE);
  return encode (f ? mode (mode::INT) : m.k);
}

struct box
{
  int v;
  box () { v = 0; }
  box (int v_) { v = v_; }
};

static int box_of (bool f)
{
  box b (7);
  /* 条件式公共类型是 `box` (then 是类值), else 是同类的左值 —— 两臂都已是
     `box`, 这一格验证同类型分支**不**被多补一次拷贝构造。 */
  const box &r = f ? box (9) : b;
  return r.v;
}

static int negated (int x)
{
  const int &r = -x;
  return r;
}

static int sum_ref (const int &a, const int &b) { return a + b; }

int main ()
{
  int ok = from_enum (true) == 10 && from_enum (false) == 20
           && box_of (true) == 9 && box_of (false) == 7 && negated (5) == -5
           && sum_ref (-3, 4) == 1;
  return ok ? 0 : 1;
}
