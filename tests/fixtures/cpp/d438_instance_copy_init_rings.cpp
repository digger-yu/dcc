// D438（由 D464 的判据位点收掉）：**实例类**的拷贝初始化必须走隐式拷贝构造，
// 不能被该类自己那条 catch-all 成员模板构造 `template<typename T> stor(const T&)`
// 在 `T = stor<…>` 代入后的那一枚特化抢走 —— [class.copy.ctor]/1（拷贝构造必是非模板）
// + [over.match.best]/7（同签名时非模板赢）。
// 三圈各一格，每格一对互不相同的源值：
//   1 局部声明        `stor<false,true> dst = src;`        11 + 13 = 24
//   2 成员 mem-init   `holder(const stor& o): slot(o)`      5 +  7 = 12
//   3 基类 mem-init   `copyh<S>::copyh(const S& o): S(o)`    3 +  4 =  7
// 任何一格退成模板那一臂都会走 `(long)x` 那条硬错；退成默认构造会把非零源值读成 0。
struct sref {
  long v;
  sref() : v(-1) {}
  sref(long x) : v(x * 2) {}
};

template <bool SE, bool HDP> struct stor : sref {
  long tag;
  stor() : sref(-1), tag(0) {}
  template <typename T> stor(const T& x);
};

template <bool SE, bool HDP> template <typename T>
stor<SE, HDP>::stor(const T& x) : sref((long)x), tag(SE ? 70 : 7) {}

struct holder {
  stor<false, true> slot;
  holder(const stor<false, true>& o) : slot(o) {}
};

template <typename S> struct copyh : S {
  copyh(const S& o) : S(o) {}
};

int main() {
  stor<false, true> src1;
  src1.v = 11;
  src1.tag = 13;
  stor<false, true> dst = src1;

  stor<false, true> src2;
  src2.v = 5;
  src2.tag = 7;
  holder h(src2);

  stor<false, true> src3;
  src3.v = 3;
  src3.tag = 4;
  copyh<stor<false, true> > c(src3);

  return (int)(dst.v + dst.tag + h.slot.v + h.slot.tag + c.v + c.tag);
  // g++ 24 + 12 + 7 = 43
}
