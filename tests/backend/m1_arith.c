/* Integer arithmetic at every width, signed and unsigned. */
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

static signed char sc(signed char a, signed char b) { return (signed char)(a * b + a / b - a % b); }
static unsigned char uc(unsigned char a, unsigned char b) { return (unsigned char)(a * b + a / b - a % b); }
static short ss(short a, short b) { return (short)(a * b + a / b - a % b); }
static unsigned short us(unsigned short a, unsigned short b) { return (unsigned short)(a * b + a / b - a % b); }
static int si(int a, int b) { return a * b + a / b - a % b; }
static unsigned ui(unsigned a, unsigned b) { return a * b + a / b - a % b; }
static long long sl(long long a, long long b) { return a * b + a / b - a % b; }
static unsigned long long ul(unsigned long long a, unsigned long long b) { return a * b + a / b - a % b; }

int main(void) {
    put_line(sc(-100, 7));
    put_line(uc(200, 7));
    put_line(ss(-30000, 77));
    put_line(us(60000, 77));
    put_line(si(-20000000, 77));
    put_line(ui(4000000000u, 77));
    put_line(sl(-90000000000000000ll, 77));
    put_line((long long)(ul(18000000000000000000ull, 77) % 1000000007));
    put_line(-7 / 2);
    put_line(-7 % 2);
    put_line((long long)(0xffffffffu / 3u));
    long long big = 0x123456789abcdefll;
    put_line(big ^ (big >> 7) ^ (big << 3));
    put_line((long long)((unsigned long long)-1 >> 1));
    put_line((-1234567) >> 3);
    put_line((int)((unsigned)-1234567 >> 3));
    int x = 5;
    x += 3; x -= 1; x *= 6; x /= 4; x %= 7; x <<= 4; x >>= 1; x &= 0x3c; x |= 0x101; x ^= 0x55;
    put_line(x);
    return x & 0x7f;
}
