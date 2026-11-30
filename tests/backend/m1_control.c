/* Branches, loops, switch, && || ?: and recursion. */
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

static int collatz(long long n) {
    int steps = 0;
    while (n != 1) {
        n = (n % 2 == 0) ? n / 2 : 3 * n + 1;
        steps++;
    }
    return steps;
}

static int classify(int c) {
    switch (c) {
    case 0: return 10;
    case 1:
    case 2: return 20;
    case -5: return 30;
    case 1000000: return 40;
    default: break;
    }
    return c > 0 && c < 100 ? 50 : (c < 0 || c == 500) ? 60 : 70;
}

static unsigned long long fact(unsigned n) { return n <= 1 ? 1 : n * fact(n - 1); }

static int fib(int n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }

static int sel(long long a, long long b) {
    int r = 0;
    for (int i = 0; i < 10; i++) {
        if (i == 3) continue;
        if (i == 8) break;
        r += (a < b) == (i & 1) ? i : -i;
    }
    do { r *= 2; } while (r < 1000 && r > -1000 && r != 0);
    return r;
}

int main(void) {
    put_line(collatz(27));
    for (int c = -6; c < 4; c++) put_i(classify(c)), putchar(' ');
    putchar('\n');
    put_line(classify(1000000));
    put_line(classify(500));
    put_line(classify(77));
    put_line(classify(700));
    put_line((long long)fact(20));
    put_line(fib(20));
    put_line(sel(1, 2));
    put_line(sel(2, 1));
    int i = 0, sum = 0;
L:  sum += i;
    if (++i < 10) goto L;
    put_line(sum);
    _Bool t = sum > 40, f = !t;
    put_line(t + f * 2 + (t && !f) * 4 + (t || f) * 8);
    return collatz(97) & 0x7f;
}
