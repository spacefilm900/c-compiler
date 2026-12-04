/* Milestone M10: fuller register allocation at -O1. Values not live
   across a call may live in caller-saved registers; values that are
   still prefer callee-saved ones. The program must match the system
   compiler. */
int printf(const char *, ...);

/* Two integer parameters, neither live across a call: the same shape
   as the assembly check in codegen_tests::registers_at_o1. */
int add(int a, int b) { return a + b; }

/* Six incoming integer arguments, all live together at entry. */
long six(char a, short b, int c, long d, unsigned char e, unsigned short f)
{
    return a * 100000 + b * 1000 + c * 100 + d * 10 + e + f;
}

/* More live values than the five callee-saved registers, and no call. */
long leaf_many(long s)
{
    long a = s + 1, b = s * 2, c = s - 3, d = s ^ 5;
    long e = s + 7, f = s * 11, g = s - 13, h = s ^ 17;
    long i = s + 19, j = s * 23, k = s - 29, l = s ^ 31;
    a += l;
    b += k;
    c += j;
    d += i;
    e += h;
    f += g;
    g += f;
    h += e;
    i += d;
    j += c;
    k += b;
    l += a;
    return a + b + c + d + e + f + g + h + i + j + k + l;
}

static long noinline_id(long x) __attribute__((noinline));
static long noinline_id(long x) { return x ^ 1; }

/* Values live across a call stay correct. */
long across(long n)
{
    long a = n, b = n + 1, c = n + 2, d = n + 3, e = n + 4;
    long t = noinline_id(a);
    return a + b + c + d + e + t;
}

/* A value that dies as a call argument may use a caller-saved register. */
long dies_as_arg(long x, long y) { return noinline_id(x + y) + 3; }

/* More values live across a call than the five callee-saved registers. */
long many_across(long n)
{
    long a = n + 1, b = n + 2, c = n + 3, d = n + 4;
    long e = n + 5, f = n + 6, g = n + 7, h = n + 8;
    long t = noinline_id(a);
    return a + b + c + d + e + f + g + h + t;
}

/* Phi and edge copies around a loop. */
long rotate(long n)
{
    long x = 1, y = 2, z = 3;
    for (long i = 0; i < n; i++) {
        long t = x + y;
        x = y;
        y = z;
        z = t;
    }
    return x + y + z;
}

int main(void)
{
    printf("%d\n", add(2, 3));
    printf("%ld\n", six(-3, -20, 7, 9, 250, 65000));
    printf("%ld\n", leaf_many(12345));
    printf("%ld\n", across(50));
    printf("%ld\n", dies_as_arg(10, 20));
    printf("%ld\n", many_across(50));
    printf("%ld\n", rotate(20));
    return 0;
}
