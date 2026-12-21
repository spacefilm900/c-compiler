/* Header-free M51 scalar IR tests: known bits, value ranges, correlated
 * branches, shift-mask-scale decoding, non-negative signed division,
 * boolean and-1 elimination, by-value struct arguments/returns, unions. */

extern int printf(const char *fmt, ...);

/* Known bits & boolean chains */
static unsigned mask_nz(unsigned char x) {
    return (x & 15u) != 0u;
}

static int bool_chain(int x) {
    int r = (x > 3);
    int nr = !r;
    return (r & 1) + ((nr & 1) << 1);
}

/* Range implication across dominating branches */
static int range_dom(int x) {
    if (x < 10) {
        if (x < 20) {
            return x + 100;
        }
        return -999;
    }
    if (x >= 0) {
        long lx = (long)x;
        return (int)(lx + (x / 8) + (x % 8));
    }
    return x * 2;
}

/* Lua-style instruction field decoding: ((inst >> k) & m) << s and PtrIndex */
typedef struct {
    long a;
    long b;
} Slot16;

static long decode_slot(const Slot16 *base, unsigned inst) {
    unsigned idx_a = (inst >> 7) & 0x1fu;
    unsigned idx_b = (inst >> 16) & 0x1fu;
    unsigned scaled = ((inst >> 12) & 0xffu) << 4;
    return base[idx_a].a + base[idx_b].b + (long)scaled;
}

/* By-value struct arguments and returns (overlapping 8-byte ABI chunks) */
struct Pair16 {
    int a;
    int b;
    long c;
};

static struct Pair16 make_pair(int x, int y, long z) {
    struct Pair16 p;
    p.a = x + 1;
    p.b = y * 3;
    p.c = z ^ 0x55aa55aaL;
    return p;
}

static long consume_pair(struct Pair16 p) {
    return (long)p.a * 7L + (long)p.b * 13L + p.c;
}

/* Union and mixed-width accesses */
union Mix8 {
    unsigned long u64;
    struct {
        unsigned int lo;
        unsigned int hi;
    } halves;
    unsigned char bytes[8];
};

static unsigned long union_roundtrip(unsigned int a, unsigned int b) {
    union Mix8 u;
    u.u64 = 0;
    u.halves.lo = a;
    u.halves.hi = b;
    unsigned long s = u.u64 + (unsigned long)u.bytes[0] + (unsigned long)u.bytes[4];
    return s;
}

/* Extended GVN: swapped compares, reassociation, algebraic identities */
static int gvn_scalar(int a, int b, int c) {
    int c1 = (a < b);
    int c2 = (b > a);
    int x = ((a + 3) + 5) - (a + 8);
    int y = (c & c) | (c ^ c);
    return (c1 == c2) + x + (y == c);
}

int main(void) {
    Slot16 table[32];
    for (int i = 0; i < 32; i++) {
        table[i].a = (long)i * 11L + 3L;
        table[i].b = (long)i * 17L - 5L;
    }

    unsigned sum_m = 0;
    int sum_b = 0;
    int sum_r = 0;
    for (int i = -16; i < 32; i++) {
        sum_m += mask_nz((unsigned char)(i & 0xff));
        sum_b += bool_chain(i);
        sum_r += range_dom(i);
    }

    long sum_d = 0;
    for (unsigned k = 0; k < 256; k++) {
        unsigned inst = (k * 2654435761u);
        sum_d += decode_slot(table, inst);
    }

    struct Pair16 p = make_pair(19, -7, 123456789L);
    long pc = consume_pair(p);
    unsigned long ur = union_roundtrip(0x12345678u, 0x9abcdef0u);
    int gv = gvn_scalar(42, 99, 0x5a5a);

    printf("%u %d %d %ld %ld %lu %d\n", sum_m, sum_b, sum_r, sum_d, pc, ur, gv);
    return 0;
}
