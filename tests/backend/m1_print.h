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
