/* M59 -O2 regression & codegen test: periodic_fill_o2, cmov_o2, rip_global_o2.
 * Header-free by project convention.
 */
int printf(const char *, ...);

int g_ext = 10;
long g_acc = 0;

__attribute__((noinline))
void fill_alt_u64(unsigned long long *a) {
    for (unsigned long i = 0; i < 25; i++) {
        a[i] = (i % 2 == 0) ? 0x1122334455667788ULL : 0x8877665544332211ULL;
    }
}

__attribute__((noinline))
void fill_alt_2d_u8(unsigned char a[4][25]) {
    for (unsigned long i = 0; i < 4; i++) {
        for (unsigned long j = 0; j < 25; j++) {
            a[i][j] = (j % 2 == 0) ? (unsigned char)0xAA : (unsigned char)0x55;
        }
    }
}

__attribute__((noinline))
void fill_period4_u16(unsigned short *a) {
    for (unsigned long i = 0; i < 34; i++) {
        a[i] = (unsigned short)(((i & 3) == 0) ? 0x1001 : ((i & 3) == 1) ? 0x2002 : ((i & 3) == 2) ? 0x3003 : 0x4004);
    }
}

__attribute__((noinline))
void fill_volatile_alt(volatile unsigned int *a) {
    for (unsigned long i = 0; i < 16; i++) {
        a[i] = (i & 1) ? 2U : 1U;
    }
}

__attribute__((noinline))
int clamp_min_max(int x, int lo, int hi) {
    int t = (x < lo) ? lo : x;
    return (t > hi) ? hi : t;
}

__attribute__((noinline))
int safe_no_speculate(const int *p, int n, int d) {
    int v = p ? *p : -1;
    int q = (d != 0) ? (n / d) : 0;
    return v + q;
}

__attribute__((noinline))
unsigned long bool_chain(short x, long a, long b) {
    _Bool bx = (_Bool)x;
    _Bool nbx = !bx;
    _Bool eq = ((a - b) == 0);
    return (unsigned long)nbx + (unsigned long)eq * 10UL;
}

__attribute__((noinline))
long update_globals(int delta) {
    g_ext += delta;
    g_acc += (long)g_ext * 3L;
    return g_acc;
}

int main(void) {
    unsigned long long u64[25];
    fill_alt_u64(u64);
    for (int i = 0; i < 25; i++) {
        unsigned long long want = (i % 2 == 0) ? 0x1122334455667788ULL : 0x8877665544332211ULL;
        if (u64[i] != want) return 1;
    }

    unsigned char u8[4][25];
    fill_alt_2d_u8(u8);
    for (int i = 0; i < 4; i++) {
        for (int j = 0; j < 25; j++) {
            unsigned char want = (j % 2 == 0) ? 0xAA : 0x55;
            if (u8[i][j] != want) return 2;
        }
    }

    unsigned short u16[34];
    fill_period4_u16(u16);
    for (int i = 0; i < 34; i++) {
        unsigned short want = (unsigned short)(((i & 3) == 0) ? 0x1001 : ((i & 3) == 1) ? 0x2002 : ((i & 3) == 2) ? 0x3003 : 0x4004);
        if (u16[i] != want) return 3;
    }

    volatile unsigned int vu[16];
    fill_volatile_alt(vu);
    for (int i = 0; i < 16; i++) {
        if (vu[i] != ((i & 1) ? 2U : 1U)) return 4;
    }

    int c1 = clamp_min_max(-5, 0, 10);
    int c2 = clamp_min_max(7, 0, 10);
    int c3 = clamp_min_max(99, 0, 10);
    if (c1 != 0 || c2 != 7 || c3 != 10) return 5;

    int x = 42;
    int s1 = safe_no_speculate((const int *)0, 10, 0);
    int s2 = safe_no_speculate(&x, 20, 4);
    if (s1 != -1 || s2 != 47) return 6;

    unsigned long b1 = bool_chain(0, 5, 5);
    unsigned long b2 = bool_chain(3, 5, 6);
    if (b1 != 11 || b2 != 0) return 7;

    long g1 = update_globals(5);
    long g2 = update_globals(-2);
    if (g_ext != 13 || g1 != 45 || g2 != 84) return 8;

    printf("ok c=%d,%d,%d s=%d,%d b=%lu,%lu g=%d,%ld\n", c1, c2, c3, s1, s2, b1, b2, g_ext, g2);
    return 0;
}
