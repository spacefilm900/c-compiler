/* M45b: block-local -O0 register tracker & address-mode folding hazards.
 * Header-free by project test convention. */
int printf(const char *, ...);
void *memcpy(void *, const void *, unsigned long);
void *memset(void *, int, unsigned long);

static int g_arr[8] = {10, 20, 30, 40, 50, 60, 70, 80};
static int g_acc = 5;

__attribute__((noinline))
static int helper(int x, int y) {
    return x * 3 - y;
}

__attribute__((noinline))
static void clobber_ptr(int *p, int v) {
    *p = v;
}

struct S {
    int a;
    short b;
    unsigned char c;
    int d;
};

__attribute__((noinline))
static int test_alloca_and_aliasing(int x) {
    int non_aliased = x + 1;
    int aliased = x + 2;
    int *p = &aliased;
    *p = 99;
    int r1 = non_aliased + aliased; /* non_aliased cached, aliased reloaded */
    clobber_ptr(p, 42);
    int r2 = non_aliased + aliased; /* both reloaded after call */
    return r1 + r2;
}

__attribute__((noinline))
static int test_hazards(int a, int b, int sh) {
    int t1 = a + 7;
    int q = a / b;
    int rem = a % b;
    int s1 = t1 << (sh & 7);
    int s2 = (t1 + q + rem) >> (sh & 3);
    int before_asm = s1 + s2;
    __asm__ volatile("nop");
    int after_asm = before_asm + t1;
    int buf1[16];
    int buf2[16];
    memset(buf1, 0, sizeof(buf1));
    buf1[3] = after_asm;
    memcpy(buf2, buf1, sizeof(buf1));
    return buf2[3] + helper(q, rem);
}

__attribute__((noinline))
static int test_address_folding(struct S *sp, long idx) {
    sp->a = g_arr[idx] + g_acc;
    sp->b = (short)(sp->a - 3);
    sp->c = (unsigned char)(sp->a & 0xff);
    sp->d = sp->a + sp->b + sp->c;
    g_arr[idx] = sp->d;
    g_acc += 1;
    return sp->d + g_arr[idx] + g_acc;
}

__attribute__((noinline))
static int test_loop_phi(int n) {
    int sum = 0;
    int i;
    for (i = 0; i < n; i++) {
        int x = g_arr[i & 7];
        int y = (i & 1) ? (x * 2) : (x + 5);
        sum += y;
    }
    return sum;
}

int main(void) {
    struct S s;
    s.a = 0; s.b = 0; s.c = 0; s.d = 0;
    int r1 = test_alloca_and_aliasing(10);
    int r2 = test_hazards(37, 5, 2);
    int r3 = test_address_folding(&s, 3);
    int r4 = test_loop_phi(12);
    printf("%d %d %d %d %d %d %d\n", r1, r2, r3, r4, s.a, (int)s.b, (int)s.c);
    return 0;
}
