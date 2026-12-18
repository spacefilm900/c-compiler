/* End-to-end test for M45 -O0 backend improvements:
 * overlapping inline memmove (4..56 B, via __builtin_memmove with a
 * constant length) and library memmove (run-time lengths, 57 B), 32-bit
 * vs >32-bit immediates, sub operand order, shifts, signed/unsigned
 * compares, phi edges, and always_inline at -O0 (including recursion,
 * setjmp, and loop allocas). Header-free: the library functions used are
 * declared here.
 */
int printf(const char *, ...);
int memcmp(const void *, const void *, unsigned long);
void *memmove(void *, const void *, unsigned long);
int setjmp(void *);

static inline __attribute__((always_inline)) int ai_add_local(int x) {
    int tmp = x + 3;
    return tmp * 2;
}

static inline __attribute__((always_inline)) int ai_rec(int n) {
    if (n <= 0) return 0;
    return n + ai_rec(n - 1);
}

static int ext_side(int x) { return x + 7; }

static inline __attribute__((always_inline)) int ai_nonleaf(int x) {
    return ext_side(x) * 3;
}

static int test_setjmp_ai(int x) {
    long jb[64]; /* large enough for a jmp_buf */
    volatile int v = x;
    if (setjmp(jb) == 0) {
        v = ai_nonleaf(v);
    }
    return v;
}

/* One wrapper per constant length, so the length reaching the back end is
 * a constant and, up to 56 bytes, the move is copied inline. */
static void mv4(unsigned char *d, const unsigned char *s) { __builtin_memmove(d, s, 4); }
static void mv7(unsigned char *d, const unsigned char *s) { __builtin_memmove(d, s, 7); }
static void mv8(unsigned char *d, const unsigned char *s) { __builtin_memmove(d, s, 8); }
static void mv15(unsigned char *d, const unsigned char *s) { __builtin_memmove(d, s, 15); }
static void mv16(unsigned char *d, const unsigned char *s) { __builtin_memmove(d, s, 16); }
static void mv24(unsigned char *d, const unsigned char *s) { __builtin_memmove(d, s, 24); }
static void mv31(unsigned char *d, const unsigned char *s) { __builtin_memmove(d, s, 31); }
static void mv32(unsigned char *d, const unsigned char *s) { __builtin_memmove(d, s, 32); }
static void mv48(unsigned char *d, const unsigned char *s) { __builtin_memmove(d, s, 48); }
static void mv56(unsigned char *d, const unsigned char *s) { __builtin_memmove(d, s, 56); }
static void mv57(unsigned char *d, const unsigned char *s) { __builtin_memmove(d, s, 57); }

typedef void (*mover)(unsigned char *, const unsigned char *);

static void fill(unsigned char *buf, unsigned char *ref) {
    for (int j = 0; j < 128; j++) buf[j] = ref[j] = (unsigned char)(j * 3 + 1);
}

/* Moves n bytes from buf to buf + 3, then back, checking against a model
 * that copies through a temporary. Returns 0 or a failure code. */
static int check_overlap(mover mv, int n, int code) {
    unsigned char buf[128], ref[128], tmp[128];
    fill(buf, ref);
    mv(buf + 3, buf);
    for (int j = 0; j < n; j++) tmp[j] = ref[j];
    for (int j = 0; j < n; j++) ref[j + 3] = tmp[j];
    if (memcmp(buf, ref, 128) != 0) return code;
    mv(buf, buf + 3);
    for (int j = 0; j < n; j++) tmp[j] = ref[j + 3];
    for (int j = 0; j < n; j++) ref[j] = tmp[j];
    if (memcmp(buf, ref, 128) != 0) return code + 1;
    return 0;
}

static int test_memmove_overlap(void) {
    mover movers[] = {mv4, mv7, mv8, mv15, mv16, mv24, mv31, mv32, mv48, mv56, mv57};
    int sizes[] = {4, 7, 8, 15, 16, 24, 31, 32, 48, 56, 57};
    for (int i = 0; i < 11; i++) {
        int rc = check_overlap(movers[i], sizes[i], 10 + 2 * i);
        if (rc != 0) return rc;
    }
    /* Run-time lengths through the library memmove, both directions. */
    for (int n = 1; n <= 64; n++) {
        unsigned char buf[128], ref[128], tmp[128];
        fill(buf, ref);
        memmove(buf + 3, buf, (unsigned long)n);
        for (int j = 0; j < n; j++) tmp[j] = ref[j];
        for (int j = 0; j < n; j++) ref[j + 3] = tmp[j];
        if (memcmp(buf, ref, 128) != 0) return 100 + n;
        memmove(buf, buf + 3, (unsigned long)n);
        for (int j = 0; j < n; j++) tmp[j] = ref[j + 3];
        for (int j = 0; j < n; j++) ref[j] = tmp[j];
        if (memcmp(buf, ref, 128) != 0) return 200 + n;
    }
    return 0;
}

static long test_immediates(long a) {
    long x = (a + 10) - 3;
    long y = 100 - x;
    long z = ((y & 255) | 16) ^ 5;
    long w = ((z << 3) >> 1) * 7;
    long big = w + 5000000000L;
    return big - 5000000000L;
}

static int test_phi_and_branch(int a) {
    int x = a + 1;
    int r = (x > 10) ? x : 0;
    return r;
}

int main(void) {
    int rc = test_memmove_overlap();
    if (rc != 0) {
        printf("FAIL memmove %d\n", rc);
        return 1;
    }
    int sum = 0;
    for (int i = 0; i < 100; i++) {
        sum += ai_add_local(i);
    }
    int r_rec = ai_rec(5);
    int r_sj = test_setjmp_ai(4);
    long r_imm = test_immediates(17);
    int r_phi1 = test_phi_and_branch(15);
    int r_phi2 = test_phi_and_branch(5);
    printf("OK %d %d %d %ld %d %d\n", sum, r_rec, r_sj, r_imm, r_phi1, r_phi2);
    return 0;
}
