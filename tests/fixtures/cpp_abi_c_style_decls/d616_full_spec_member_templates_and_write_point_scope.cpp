/* D616: member class templates declared inside an explicit specialization belong
   to that specialization (both written with the full chain and bare from its own
   body), and a relative qualified NTTP spelling takes its value from the *write
   point* — namespace n writes `Shadow::v` = 3, the same spelling at global scope
   is 1. The two spellings are two specializations (value is identity). */
#include <cstdio>

enum Shadow : int { v = 1 };

namespace n {
enum Shadow : int { v = 3 };
template <class T> struct tr;
template <> struct tr<int> {
    template <int V> struct Box { static const int got = V; };
    int from_body () { return (int) Box<4>::got; }
};
template <class T> int chain_in_body () { return (int) tr<int>::Box<Shadow::v>::got; }
int ns_write_now () { return (int) tr<int>::Box<Shadow::v>::got; }
}

int main () {
    n::tr<int> t;
    printf ("full_chain %d\n", (int) n::tr<int>::Box<3>::got);
    printf ("spec_body %d\n", t.from_body ());
    printf ("ns_write %d\n", n::ns_write_now ());
    printf ("global_write %d\n", (int) n::tr<int>::Box<Shadow::v>::got);
    printf ("chain_in_body %d\n", n::chain_in_body<int> ());
    return 0;
}
