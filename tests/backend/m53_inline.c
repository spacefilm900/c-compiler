/* M53: small external-linkage leaf inlining at loop sites (inline_leaf_o2),
 * static twin, address-taken and noinline negative cases, and frameless leaf
 * functions including >6 stack arguments (leaf_frame_o2).
 * Header-free by repository convention.
 */

extern int printf(const char *, ...);

typedef unsigned long long u64;

void ext_leaf_mix(u64 *seed, u64 v) {
    *seed ^= v + 2654435769ULL + (*seed << 6) + (*seed >> 2);
}

static void stat_leaf_mix(u64 *seed, u64 v) {
    *seed ^= v + 2654435769ULL + (*seed << 6) + (*seed >> 2);
}

void addr_taken_leaf(u64 *seed, u64 v) {
    *seed ^= v + 2654435769ULL + (*seed << 6) + (*seed >> 2);
}

__attribute__((noinline))
void noinline_leaf(u64 *seed, u64 v) {
    *seed ^= v + 2654435769ULL + (*seed << 6) + (*seed >> 2);
}

/* Escape addr_taken_leaf's address into a global table. */
void (*volatile escaped_fn)(u64 *, u64) = addr_taken_leaf;

/* Frameless leaf with 8 integer parameters (2 passed on the stack). */
__attribute__((noinline))
long long leaf_8_args(long long a, long long b, long long c, long long d,
                      long long e, long long f, long long g, long long h) {
    return (a + b) * 3 + (c - d) * 5 + (e + f) * 7 + (g * 11 - h * 13);
}

/* Small pure leaf exercising frameless leaf_frame_o2. */
__attribute__((noinline))
long long leaf_fixed_mul(int a, int b) {
    return ((long long)a * (long long)b) >> 16;
}

static u64 arr_a[16];
static u64 arr_b[16];

/* Large caller with many loop and non-loop calls to ext_leaf_mix and
 * stat_leaf_mix, plus cold/loop calls to addr_taken_leaf and noinline_leaf.
 */
__attribute__((noinline))
u64 big_caller(int n) {
    u64 s1 = 1;
    u64 s2 = 1;
    u64 s3 = 1;
    u64 s4 = 1;
    int i;

    /* Non-loop sites */
    ext_leaf_mix(&s1, 101);
    stat_leaf_mix(&s2, 101);
    addr_taken_leaf(&s3, 101);
    noinline_leaf(&s4, 101);

    /* Many loop sites across separate loops */
    for (i = 0; i < n; i++) {
        ext_leaf_mix(&s1, arr_a[i & 15]);
        ext_leaf_mix(&s1, arr_b[i & 15]);
        ext_leaf_mix(&s1, arr_a[(i + 1) & 15]);
        ext_leaf_mix(&s1, arr_b[(i + 1) & 15]);
        ext_leaf_mix(&s1, arr_a[(i + 2) & 15]);
        ext_leaf_mix(&s1, arr_b[(i + 2) & 15]);
        ext_leaf_mix(&s1, arr_a[(i + 3) & 15]);
        ext_leaf_mix(&s1, arr_b[(i + 3) & 15]);

        stat_leaf_mix(&s2, arr_a[i & 15]);
        stat_leaf_mix(&s2, arr_b[i & 15]);
        stat_leaf_mix(&s2, arr_a[(i + 1) & 15]);
        stat_leaf_mix(&s2, arr_b[(i + 1) & 15]);
        stat_leaf_mix(&s2, arr_a[(i + 2) & 15]);
        stat_leaf_mix(&s2, arr_b[(i + 2) & 15]);
        stat_leaf_mix(&s2, arr_a[(i + 3) & 15]);
        stat_leaf_mix(&s2, arr_b[(i + 3) & 15]);

        addr_taken_leaf(&s3, arr_a[i & 15]);
        addr_taken_leaf(&s3, arr_b[i & 15]);
        addr_taken_leaf(&s3, arr_a[(i + 1) & 15]);
        addr_taken_leaf(&s3, arr_b[(i + 1) & 15]);
        addr_taken_leaf(&s3, arr_a[(i + 2) & 15]);
        addr_taken_leaf(&s3, arr_b[(i + 2) & 15]);
        addr_taken_leaf(&s3, arr_a[(i + 3) & 15]);
        addr_taken_leaf(&s3, arr_b[(i + 3) & 15]);

        noinline_leaf(&s4, arr_a[i & 15]);
        noinline_leaf(&s4, arr_b[i & 15]);
        noinline_leaf(&s4, arr_a[(i + 1) & 15]);
        noinline_leaf(&s4, arr_b[(i + 1) & 15]);
        noinline_leaf(&s4, arr_a[(i + 2) & 15]);
        noinline_leaf(&s4, arr_b[(i + 2) & 15]);
        noinline_leaf(&s4, arr_a[(i + 3) & 15]);
        noinline_leaf(&s4, arr_b[(i + 3) & 15]);
    }

    if (s1 != s2 || s1 != s3 || s1 != s4) {
        return 0;
    }
    /* Exercise escaped function pointer too */
    escaped_fn(&s1, 777);
    stat_leaf_mix(&s2, 777);
    if (s1 != s2) {
        return 0;
    }
    return s1;
}

int main(void) {
    int i;
    for (i = 0; i < 16; i++) {
        arr_a[i] = (u64)(i * 17 + 3);
        arr_b[i] = (u64)(i * 31 + 9);
    }
    u64 h = big_caller(12);
    if (h == 0) {
        return 1;
    }
    long long s8 = leaf_8_args(1, 2, 3, 4, 5, 6, 7, 8);
    /* (1+2)*3 + (3-4)*5 + (5+6)*7 + (7*11 - 8*13) = 9 - 5 + 77 - 27 = 54 */
    if (s8 != 54) {
        return 2;
    }
    long long fm = leaf_fixed_mul(65536 * 3, 65536 * 5);
    if (fm != 65536LL * 15) {
        return 3;
    }
    printf("ok %llu %lld %lld\n", h, s8, fm);
    return 0;
}
