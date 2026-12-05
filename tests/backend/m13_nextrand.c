/* Lua 5.4's 64-bit nextrand (xoshiro256**): inlining rotl, then constfold
 * and GVN, used to list the store to state[3] before the inlined body.
 * Linear-scan positions followed func.blocks order, so the state pointer's
 * home (%rdi) was reused before that store, which still used 24(%rdi). */
#include <stdio.h>

typedef unsigned long long Rand64;

static Rand64 rotl(Rand64 x, int n) {
    return (x << n) | ((x & 0xffffffffffffffffu) >> (64 - n));
}

static Rand64 nextrand(Rand64 *state) {
    Rand64 state0 = state[0];
    Rand64 state1 = state[1];
    Rand64 state2 = state[2] ^ state0;
    Rand64 state3 = state[3] ^ state1;
    Rand64 res = rotl(state1 * 5, 7) * 9;
    state[0] = state0 ^ state3;
    state[1] = state1 ^ state2;
    state[2] = state2 ^ (state1 << 17);
    state[3] = rotl(state3, 45);
    return res;
}

int main(void) {
    Rand64 s[4] = {1, 2, 3, 4};
    for (int i = 0; i < 4; i++) {
        Rand64 r = nextrand(s);
        printf("%llu %llu %llu %llu %llu\n", r, s[0], s[1], s[2], s[3]);
    }
    return 0;
}
