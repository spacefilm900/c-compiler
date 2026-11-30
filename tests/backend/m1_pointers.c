/* Local arrays and structs, pointer arithmetic, pointers to functions,
   six arguments, char and short arguments and results. */
/* Printing without string constants: digits through putchar. */
int putchar(int c);

static void put_u(unsigned long long v) {
    char buf[24];
    int n = 0;
    do {
        buf[n++] = (char)('0' + v % 10);
        v /= 10;
    } while (v != 0);
    while (n > 0)
        putchar(buf[--n]);
}

static void put_i(long long v) {
    if (v < 0) {
        putchar('-');
        put_u(0ull - (unsigned long long)v);
    } else {
        put_u((unsigned long long)v);
    }
}

static void put_line(long long v) {
    put_i(v);
    putchar('\n');
}

struct point { int x; short y; char tag; long long z; };

static long long six(char a, short b, int c, long long d, unsigned char e, unsigned short f) {
    return a * 100000 + b * 1000 + c * 100 + d * 10 + e + f;
}

static signed char neg(signed char c) { return (signed char)-c; }
static unsigned short half(unsigned short s) { return (unsigned short)(s / 2); }

static int apply(int (*f)(int, int), int a, int b) { return f(a, b); }
static int add(int a, int b) { return a + b; }
static int sub(int a, int b) { return a - b; }

static void fill(int *p, int n) {
    for (int i = 0; i < n; i++)
        p[i] = i * i - 3 * i;
}

static long long sum(const int *begin, const int *end) {
    long long s = 0;
    while (begin < end)
        s += *begin++;
    return s;
}

int main(void) {
    int a[16];
    fill(a, 16);
    put_line(sum(a, a + 16));
    put_line(&a[12] - &a[3]);
    struct point p = { 3, -4, 'q', 1ll << 40 };
    struct point q;
    q = p;
    q.y = (short)(q.y * 1000);
    struct point *pp = &q;
    put_line(pp->x + pp->y + pp->tag + (pp->z >> 30));
    struct point arr[3] = { { 1, 2, 3, 4 }, { 5, 6, 7, 8 } };
    put_line(arr[1].z + arr[2].x + arr[0].tag);
    put_line(six(-3, -20, 7, 9, 250, 65000));
    put_line(neg(-128));
    put_line(neg(5));
    put_line(half(65535));
    int (*ops[2])(int, int) = { add, sub };
    put_line(apply(ops[0], 40, 2) * apply(ops[1], 40, 2));
    char buf[5] = { 'h', 'c', 'c', '\n', 0 };
    for (char *c = buf; *c; c++)
        putchar(*c);
    unsigned char bytes[4] = { 0x78, 0x56, 0x34, 0x12 };
    unsigned word = 0;
    for (int i = 3; i >= 0; i--)
        word = word << 8 | bytes[i];
    put_line((long long)word);
    return (int)(sum(a, a + 4) & 0x7f);
}
