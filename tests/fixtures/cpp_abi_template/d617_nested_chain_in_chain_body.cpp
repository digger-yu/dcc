/* D617: a chain written inside the body of a chain-tail instance
   (`tr<int>::Box<2>::Inner<1>::val ()`) must instantiate its own tail
   (`tr<int>::Box<Shadow::v>`) as a sibling instance — and the relative NTTP
   spelling still takes its value from the *write point* (namespace n → 3).
   `Box<2>` and `Box<3>` stay two instances; the tail member kind (static data,
   static function, enumerator) does not change the landing path. */
#include <cstdio>

namespace n {
enum Shadow : int { v = 3 };
template <class T> struct tr;
template <> struct tr<int> {
    template <int V> struct Box {
        static const int got = V;
        static int fn () { return V; }
        enum { en = V };
        template <int W> struct Inner {
            static int val () { return (int) tr<int>::Box<Shadow::v>::got; }
            static int dep () { return (int) tr<int>::Box<W>::got; }
            static int kinds () {
                return (int) tr<int>::Box<Shadow::v>::fn () + (int) tr<int>::Box<Shadow::v>::en * 10;
            }
            template <int X> struct Innermost {
                static int val () { return (int) tr<int>::Box<Shadow::v>::got; }
            };
        };
    };
};
}

int main () {
    printf ("d617_chain_in_body %d\n", n::tr<int>::Box<2>::Inner<1>::val ());
    printf ("d617_two_instances %d %d %d\n", (int) n::tr<int>::Box<2>::got,
            (int) n::tr<int>::Box<3>::got, n::tr<int>::Box<2>::Inner<1>::val ());
    printf ("d617_dependent_arg %d\n", n::tr<int>::Box<2>::Inner<5>::dep ());
    printf ("d617_member_kinds %d\n", n::tr<int>::Box<2>::Inner<1>::kinds ());
    printf ("d617_three_level %d\n", n::tr<int>::Box<2>::Inner<1>::Innermost<1>::val ());
    return 0;
}
