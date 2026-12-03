/* Milestone M8: register promotion and linear-scan allocation (-O1).
   Each function stresses one way values in registers can go wrong; the
   program prints the results and must match the system compiler. */
int printf(const char *, ...);
typedef struct { long buf[64]; } jmp_buf_t;
int setjmp(void *);
void longjmp(void *, int);

/* A loop-carried variable whose old value is used after the loop (the
   "lost copy" problem: the edge copy must not run on the exit edge). */
double halve_until_one(void) {
    double c, d = 1.0;
    volatile double b;
    do {
        c = d;
        d = c * 0.5;
        b = 1 + d;
    } while (b != 1.0);
    return c;
}

/* Two variables swapped every iteration: the edge copies form a cycle
   (the "swap" problem). */
long swap_loop(long a, long b, int n) {
    for (int i = 0; i < n; i++) {
        long t = a;
        a = b;
        b = t + i;
    }
    return a * 1000 + b;
}

/* Fibonacci by rotation of three values. */
unsigned rotate3(int n) {
    unsigned x = 0, y = 1, z = 1;
    while (n-- > 0) {
        unsigned t = x + y + z;
        x = y;
        y = z;
        z = t;
    }
    return x ^ y ^ z;
}

/* More live values than registers: some must be spilled. */
long many_live(long s) {
    long a = s + 1, b = s * 2, c = s - 3, d = s ^ 5, e = s + 7, f = s * 11;
    long g = s - 13, h = s ^ 17, i = s + 19, j = s * 23;
    for (int k = 0; k < 10; k++) {
        a += b; b += c; c += d; d += e; e += f;
        f += g; g += h; h += i; i += j; j += a;
    }
    return a + b + c + d + e + f + g + h + i + j;
}

/* Values live across calls stay in callee-saved registers. */
static long noinline_add(long x, long y) __attribute__((noinline));
static long noinline_add(long x, long y) { return x + y; }
long across_calls(long n) {
    long acc = 0, prod = 1;
    double f = 0.5;
    float g = 1.25f;
    for (long i = 1; i <= n; i++) {
        acc = noinline_add(acc, i);
        prod = noinline_add(prod, prod & 7);
        f = f * 1.5 + (double)noinline_add(i, 0);
        g = g + (float)i;
    }
    return acc + prod + (long)f + (long)g;
}

/* Many parameters, some on the stack, of mixed classes. */
double params(int a, long b, short c, signed char d, _Bool e, unsigned f,
              double x, float y, long g, long h, double z, int i, long j) {
    return a + b + c + d + e + f + x + y + g + h + z + i + j;
}

/* Narrow integer values kept in registers keep their wrap-around. */
int narrow(int n) {
    unsigned char u = 250;
    signed char s = 120;
    unsigned short w = 65530;
    _Bool flag = 0;
    for (int i = 0; i < n; i++) {
        u += 3;
        s += 5;
        w += 7;
        flag = !flag;
    }
    return u * 7 + s * 3 + w + flag;
}

/* An address-taken variable stays in memory; others around it promote. */
static void bump(int *p) { *p += 10; }
int address_taken(int n) {
    int kept = 1, promoted = 2;
    for (int i = 0; i < n; i++) {
        bump(&kept);
        promoted += kept;
    }
    return kept + promoted;
}

/* A switch whose cases feed a phi. */
int switch_phi(int n) {
    int total = 0;
    for (int i = 0; i < n; i++) {
        int v;
        switch (i % 5) {
        case 0: v = 1; break;
        case 1: v = total; break;
        case 2: v = i * 3; break;
        case 3: v = -total; break;
        default: v = 7;
        }
        total += v;
    }
    return total;
}

/* setjmp: the function keeps its locals in memory. */
static jmp_buf_t env;
static void jump_back(int v) { longjmp(&env, v); }
int with_setjmp(void) {
    volatile int count = 0;
    int r;
    /* C11 7.13.1.1: setjmp may be the entire controlling expression of
       a selection statement. An initializer is not a permitted context. */
    switch (setjmp(&env)) {
    case 0:
        r = 0;
        break;
    case 1:
        r = 1;
        break;
    case 2:
        r = 2;
        break;
    default:
        r = 3;
        break;
    }
    count++;
    if (r < 3)
        jump_back(r + 1);
    return count * 10 + r;
}

int main(void) {
    printf("%.17g\n", halve_until_one());
    printf("%ld\n", swap_loop(3, 4, 7));
    printf("%u\n", rotate3(40));
    printf("%ld\n", many_live(12345));
    printf("%ld\n", across_calls(50));
    printf("%.6g\n", params(1, 2, 3, 4, 1, 6, 7.5, 8.25f, 9, 10, 11.5, 12, 13));
    printf("%d\n", narrow(100));
    printf("%d\n", address_taken(5));
    printf("%d\n", switch_phi(23));
    printf("%d\n", with_setjmp());
    return 0;
}
