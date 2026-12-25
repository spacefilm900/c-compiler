/* M57: -O2 extended inlining (inline_o2_ext), loop-carried scalar promotion
 * (scalar_prom_o2), and hoisted-pattern 64-byte SSE2 memfill64 loop
 * (memfill64_loop_o2). Header-free differential test. */

int printf(const char *, ...);

static unsigned long long g_seed = 0x123456789abcdef0ULL;
static unsigned long long g_buf[71]; /* 568 bytes = 8 * 64 + 32 + 16 + 8 */
static unsigned int g_buf32[133];    /* 532 bytes = 8 * 64 + 16 + 4 */
static volatile int g_vol_sink = 0;

/* 1. memfill64_loop_o2: large constant non-zero 64-bit & 32-bit fills with tails. */
void fill_large_u64(void) {
    for (int i = 0; i < 71; i++) {
        g_buf[i] = 0x1122334455667788ULL;
    }
}

void fill_large_u32(void) {
    for (int i = 0; i < 133; i++) {
        g_buf32[i] = 0xdeadbeefU;
    }
}

/* 2. scalar_prom_o2: guaranteed-entry top-tested loop updating global scalar. */
void accum_seed_fixed(const unsigned long long *arr) {
    for (int i = 0; i < 64; i++) {
        g_seed = (g_seed * 6364136223846793005ULL + 1442695040888963407ULL) ^ arr[i];
    }
}

/* Negative case: 0-trip possible loop must preserve exact value when n == 0. */
void accum_seed_dyn(const unsigned long long *arr, int n) {
    for (int i = 0; i < n; i++) {
        g_seed ^= arr[i] + (unsigned long long)i;
    }
}

/* Negative case: aliasing pointer may point to g_seed. */
void accum_seed_alias(unsigned long long *p) {
    for (int i = 0; i < 8; i++) {
        g_seed += (unsigned long long)i;
        *p ^= 0x55ULL;
    }
}

/* 3. inline_o2_ext: single-site internal callee with small alloca + small non-leaf helper. */
static int cold_path(int x) {
    g_vol_sink = x;
    return x * 3 + 1;
}

static int small_fast_helper(int x) {
    if (x == 0) {
        return cold_path(x);
    }
    return x + 17;
}

static int single_site_with_alloca(int n) {
    int tmp[4];
    tmp[0] = n;
    tmp[1] = n + 1;
    tmp[2] = n + 2;
    tmp[3] = n + 3;
    return tmp[0] + tmp[1] + tmp[2] + tmp[3];
}

int run_inline_cases(int a, int b) {
    int s = 0;
    if (a < 0) {
        s += single_site_with_alloca(b);
    }
    s += small_fast_helper(a);
    s += small_fast_helper(b);
    return s;
}

int main(void) {
    fill_large_u64();
    fill_large_u32();

    unsigned long long check = 0;
    for (int i = 0; i < 71; i++) {
        if (g_buf[i] != 0x1122334455667788ULL) return 1;
    }
    for (int i = 0; i < 133; i++) {
        if (g_buf32[i] != 0xdeadbeefU) return 2;
    }

    accum_seed_fixed(g_buf);
    check ^= g_seed;

    unsigned long long before = g_seed;
    accum_seed_dyn(g_buf, 0);
    if (g_seed != before) return 3;
    accum_seed_dyn(g_buf, 5);
    check ^= g_seed;

    accum_seed_alias(&g_seed);
    check ^= g_seed;

    int r1 = run_inline_cases(5, 10);
    int r2 = run_inline_cases(-2, 0);
    check ^= (unsigned long long)(unsigned int)(r1 * 31 + r2);

    printf("m57 %llu %d %d\n", check, r1, r2);
    return 0;
}
