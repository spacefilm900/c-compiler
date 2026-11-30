/* Comparisons and conversions at every width, at their boundaries. */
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

static int cmp_s(long long a, long long b) {
    return (a < b) | (a <= b) << 1 | (a > b) << 2 | (a >= b) << 3 | (a == b) << 4 | (a != b) << 5;
}

static int cmp_u(unsigned a, unsigned b) {
    return (a < b) | (a <= b) << 1 | (a > b) << 2 | (a >= b) << 3 | (a == b) << 4 | (a != b) << 5;
}

static int cmp_c(signed char a, unsigned char b) { return (a < b) + 2 * (a == (signed char)b); }

static int cmp_p(const int *a, const int *b) { return (a < b) + 2 * (a == b) + 4 * (a > b); }

int main(void) {
    long long vals[6] = { 0, 1, -1, 0x7fffffffffffffffll, -0x7fffffffffffffffll - 1, 255 };
    for (int i = 0; i < 6; i++) {
        for (int j = 0; j < 6; j++) {
            put_i(cmp_s(vals[i], vals[j]));
            putchar(' ');
            put_i(cmp_u((unsigned)vals[i], (unsigned)vals[j]));
            putchar(' ');
        }
        putchar('\n');
    }
    put_line(cmp_c(-1, 255));
    put_line(cmp_c(5, 5));
    int arr[3];
    put_line(cmp_p(&arr[0], &arr[2]) * 10 + cmp_p(&arr[2], &arr[2]) + cmp_p(&arr[2], &arr[1]) * 100);
    for (int i = 0; i < 6; i++) {
        long long v = (long long)((unsigned long long)vals[i] * 0x10203u - 7);
        signed char c = (signed char)v;
        unsigned char uc = (unsigned char)v;
        short s = (short)v;
        unsigned short us = (unsigned short)v;
        int n = (int)v;
        unsigned un = (unsigned)v;
        put_i(c); putchar(' ');
        put_i(uc); putchar(' ');
        put_i(s); putchar(' ');
        put_i(us); putchar(' ');
        put_i(n); putchar(' ');
        put_i(un); putchar(' ');
        put_i((long long)c + uc + s + us + n + un);
        putchar(' ');
        _Bool b = v;
        put_i(b + (_Bool)(v & 0x100) * 2);
        putchar('\n');
    }
    return 0;
}
