/* A byval copy uses `rep movsb`, which overwrites %rsi, %rdi and %rcx.
   Integer arguments that live in those registers and die at the call
   must still reach their ABI registers afterwards (tests/xabi/01_agg.c
   many(), tests/xabi/07_int128_record.c show()). */
int printf(const char *, ...);

struct Big {
    long a, b, c;
};

__attribute__((noinline)) static int take(int a, int b, struct Big g, int c)
{
    return a + b + (int)g.a + (int)g.b + (int)g.c + c;
}

int main(void)
{
    volatile int x = 1, y = 2, z = 4;
    volatile long a = 10, b = 20, c = 30;
    struct Big g = {a, b, c};
    int got = take(x, y, g, z);
    printf("%d\n", got);
    return got == 67 ? 0 : 1;
}
