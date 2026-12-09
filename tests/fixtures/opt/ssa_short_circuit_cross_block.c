/* 短路 `&&` / `||` 与三元 `?:` 的**跨块纯度判定**夹具。
 *
 * SSA 管线在降级 `&&`/`||` 的右操作数、或三元 `?:` 的某个分支时，会问一句：
 * 「刚降级出来的那段指令是不是纯的？」纯 ⇒ 可以用 Select/无分支形式求值；
 * 不纯 ⇒ 整函数放弃 SSA 化，留在 AST 通道（那里是真分支，短路语义天然成立）。
 *
 * 旧的纯度判定只看**当前基本块**新发射的指令。但 `assert(c)` 这类
 * 「条件不成立才调用」的表达式，其调用指令落在**失败分支那个块**里
 * （标准库的 `assert` 展开成 `((c) ? (void)0 : __assert_fail(...))`，
 * dcc 为那个失败分支单独建块），当前块里只剩纯的比较与转换
 * ⇒ 判成「纯」⇒ 右操作数/分支被**急切求值** ⇒ **短路语义丢失**。
 *
 * 本夹具按 Lua 5.5.1 的真实形状复刻（`lopcodes.c` 的 `luaP_isIT` 与
 * `ltable.c` 的 `keyinarray`）：
 *
 *   GETARG_B(i)  = check_exp(checkopm(i, iABC), getarg(i, POS_B, SIZE_B))
 *   check_exp(c,e) = (lua_assert(c), (e))            // llimits.h
 *   lua_assert(c)  = assert(c)                       // ltests.h 的 LUA_DEBUG 构建
 *   assert(c)      = ((c) ? (void)0 : __assert_fail(...))  // 调用在**失败分支块**
 *
 * 于是「`&&` 的右操作数里嵌着一个 assert，其失败分支是一个独立的基本块」
 * —— 这正是旧判定漏掉的那一种。
 *
 * 两种形态各自的实测后果：
 *
 *   1. 短路（`lopcodes.c` 的 `luaP_isIT`）：
 *        testITMode(GET_OPCODE(i)) && GETARG_B(i) == 0
 *      对 **it 标志为假**（testITMode 为假 ⇒ 右操作数**不该**求值）的指令，
 *      buggy dcc 仍急切求值 GETARG_B ⇒ `assert(checkopm(i, iABC))` 对
 *      mode≠iABC 的**合法**指令也触发 ⇒ -O1 起 SIGABRT（-O0 不走 SSA，
 *      因而正常）。官方套件的 ltests 路径因此全红。
 *
 *   2. 三元（`ltable.c` 的 `keyinarray`）：
 *        (ttisinteger(key)) ? ikeyinarray(t, ivalue(key)) : 0
 *      里 `ivalue(key)` 的 `lua_assert` 被提前求值 ⇒ 字符串键也触发断言。
 *
 * 通过: exit 0（期望值取自 gcc 参照）
 */
#include <assert.h>
#include <stdio.h>

/* ---- Lua 的操作码模式表（只保留本夹具需要的三个码） ---- */
enum OpMode { iABC, iABx, iAsBx, iAx };

#define opmode(mm, ot, it, t, a, m) \
    (((mm) << 7) | ((ot) << 6) | ((it) << 5) | ((t) << 4) | ((a) << 3) | (m))

#define NUM_OPCODES 3
static const unsigned char luaP_opmodes[NUM_OPCODES] = {
    /* it 标志为假, mode=iABx（非 iABC）⇒ GETARG_B 的 assert 对它本该失败，
     * 但因为 testITMode 为假、右操作数不该求值，所以根本不该触发。 */
    opmode(0, 0, 0, 0, 0, iABx),
    /* it 标志为真, mode=iABC。 */
    opmode(0, 0, 1, 0, 0, iABC),
    /* it 标志为假, mode=iABC。 */
    opmode(0, 0, 0, 0, 0, iABC),
};

#define getOpMode(m) (luaP_opmodes[m] & 7)
#define testITMode(m) (luaP_opmodes[m] & (1 << 5))
#define GET_OPCODE(i) ((i) & 0x7F)
#define MASK1(n, p) ((~((~(unsigned)0) << (n))) << (p))
#define POS_B 9
#define SIZE_B 8
#define getarg(i, pos, size) (int)(((i) >> (pos)) & MASK1(size, 0))
#define checkopm(i, m) (getOpMode(GET_OPCODE(i)) == (m))

/* llimits.h: check_exp(c,e) = (lua_assert(c), (e)) */
#define check_exp(c, e) ((assert(c), (e)))
#define GETARG_B(i) check_exp(checkopm(i, iABC), getarg(i, POS_B, SIZE_B))

/* lopcodes.c: luaP_isIT */
int luaP_isIT(unsigned i) {
    return testITMode(GET_OPCODE(i)) && GETARG_B(i) == 0;
}

/*
 * 三元形态（ltable.c 的 keyinarray）：
 *   (ttisinteger(key)) ? ikeyinarray(t, ivalue(key)) : 0
 * `ivalue(key)` 的 assert 在**分支内部**；旧判定只看当前块 ⇒ Select 把
 * 两个分支都算完 ⇒ assert 被提前求值。
 *
 * 这里把「key 是整数」换成一个可观测的标志：非整数时 ivalue 的 assert
 * 不该触发（因为三元选了 else 分支），但旧实现会把它算出来。
 */
static int key_is_int = 0;

#define ttisinteger(k) (key_is_int)
#define ivalue(k) check_exp(ttisinteger(k), (k) * 10)

int keyinarray(int t, int key) {
    return ttisinteger(key) ? (ivalue(key) + t) : 0;
}

int main(void) {
    /* 短路形态：opcode 0 的 it 标志为假 ⇒ 右操作数不得求值 ⇒ assert 不触发。
     * buggy dcc 在 -O1 及以上会急切求值 ⇒ assert 对 mode≠iABC 触发 ⇒ abort。
     * （abort 也是缺陷的表现，但为了让两条形态都能在同一个夹具里被观测，
     *   三元形态改用「计数式断言」，只记录是否被触发、不终止进程。） */
    printf("isIT(instr0)=%d\n", luaP_isIT(0));

    /* 同一个函数再跑一次 it 标志为真的码：右操作数**必须**求值，
     * 而它 mode=iABC ⇒ assert 通过（不失败）；getarg 取到的 B 字段是 0，
     * 所以 GETARG_B(i) == 0 成立 ⇒ 整体返回 1。 */
    printf("isIT(instr1)=%d\n", luaP_isIT(1));

    /* 三元形态：key 不是整数 ⇒ 走 else 分支 ⇒ ivalue 的 assert 不得触发。
     * 旧实现的 Select 会把 then 分支也算出来 ⇒ assert 被触发。 */
    key_is_int = 0;
    printf("keyinarray(not-int)=%d\n", keyinarray(7, 3));

    /* 三元形态：key 是整数 ⇒ 走 then 分支 ⇒ ivalue 的 assert 成立（不失败）。 */
    key_is_int = 1;
    printf("keyinarray(int)=%d\n", keyinarray(7, 3));

    return 0;
}
