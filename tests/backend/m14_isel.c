/* M14: register-aware instruction selection at -O1. Each function
   exercises one pattern of src/backend/direct.rs; main prints the
   results so the oracle (cc) and both own levels must agree. */
int printf(const char *, ...);

__attribute__((noinline)) int sub_rev(int a, int b) { return b - a * 3; }
__attribute__((noinline)) unsigned shl_var(unsigned x, int n) { return x << n; }
__attribute__((noinline)) int sar_var(int x, int n) { return x >> n; }
__attribute__((noinline)) unsigned long shr_var(unsigned long x, unsigned long n) { return x >> n; }
__attribute__((noinline)) long sel(int c, long a, long b) { return c ? a : b; }
__attribute__((noinline)) int sel_imm(int c, int a) { return c > 5 ? a : 42; }
__attribute__((noinline)) int is_zero(long x) { return x == 0; }
__attribute__((noinline)) int ucmp(unsigned a, unsigned b) { return 7 < a && a <= b; }
__attribute__((noinline)) int bytes(const unsigned char *p, const signed char *q, int i) {
    return p[i] + q[i + 1] * 2;
}
__attribute__((noinline)) int shorts(const unsigned short *p, const short *q, long i) {
    return p[i] - q[i];
}
struct T { int a; char pad[20]; };
__attribute__((noinline)) int odd_scale(struct T *t, long i) { return t[i].a; }
__attribute__((noinline)) int odd_scale32(struct T *t, int i) { return t[i].a + t[i + 1].a; }
__attribute__((noinline)) void store_imm(long *p, int i) { p[i] = -5; p[i + 1] = 1L << 40; }
__attribute__((noinline)) int sw(int x) {
    switch (x) {
    case 1: return 10;
    case 2: return 20;
    case 7: return 70;
    default: return -1;
    }
}
__attribute__((noinline)) int disp(int op) {
    static void *tab[] = {&&a, &&b, &&c};
    int r = 0;
    goto *tab[op % 3];
a:  r += 1;
b:  r += 2;
c:  r += 4;
    return r;
}
__attribute__((noinline)) unsigned mix(unsigned a, unsigned b, unsigned c) {
    unsigned x = a ^ (b >> 3);
    unsigned y = (x + c) * 2654435761u;
    return (y >> (a & 7)) | (x << 1);
}
__attribute__((noinline)) long walk(const int *p, int n, int lim) {
    long s = 0;
    for (int i = 0; i < n; i++) {
        int v = p[i];
        if (v > lim && i != 3)
            s += v ^ (v >> 2);
        else
            s -= 3;
    }
    return s;
}

/* Review fixes: an unused division must not share a register with an
   operand still read later; a fused compare against a symbol takes the
   general compare; a volatile reload is not forwarded. */
int g_target;
__attribute__((noinline)) int keep_a(int a, int b) { int q = a / b; (void)q; return a; }
__attribute__((noinline)) long keep_t(long a, long b) { long t = a + 1; long q = t % b; (void)q; return t * 3; }
__attribute__((noinline)) int is_target(int *p, int k) {
    int *r = p + k;
    if (r == &g_target) return 1;
    return 2;
}
__attribute__((noinline)) long vol_twice(long x) { volatile long v; v = x; return v + v; }

int main(void) {
    unsigned char ub[8] = {1, 200, 3, 4, 250, 6, 7, 8};
    signed char sb[8] = {-1, -100, 3, 4, -5, 6, 7, 8};
    unsigned short us[4] = {1, 65535, 3, 40000};
    short ss[4] = {-1, -32768, 3, 4};
    struct T t[4] = {{11}, {22}, {33}, {44}};
    long st[4] = {0};
    int arr[8] = {5, 9, -3, 12, 100, 7, 8, -40};
    printf("%d %u %d %lu\n", sub_rev(3, 100), shl_var(3, 9), sar_var(-1000, 3), shr_var(~0ul, 60));
    printf("%ld %ld %d %d\n", sel(1, 5, 6), sel(0, 5, 6), sel_imm(9, 1), sel_imm(2, 1));
    printf("%d %d %d %d %d\n", is_zero(0), is_zero(-7), ucmp(8, 9), ucmp(7, 9), ucmp(9, 8));
    printf("%d %d %d %d\n", bytes(ub, sb, 1), bytes(ub, sb, 3), shorts(us, ss, 1), shorts(us, ss, 3));
    printf("%d %d %d\n", odd_scale(t, 2), odd_scale32(t, 1), odd_scale32(t, 2));
    store_imm(st, 1);
    printf("%ld %ld %ld\n", st[0], st[1], st[2]);
    printf("%d %d %d %d\n", sw(1), sw(2), sw(7), sw(3));
    printf("%d %d %d\n", disp(0), disp(1), disp(5));
    printf("%u %u\n", mix(1, 2, 3), mix(0xdeadbeef, 0x12345678, 99));
    printf("%ld %ld\n", walk(arr, 8, 6), walk(arr, 8, -100));
    printf("%d %ld %d %d %ld\n", keep_a(7, 2), keep_t(10, 4), is_target(&g_target, 0), is_target(&g_target + 1, 0), vol_twice(21));
    return 0;
}
