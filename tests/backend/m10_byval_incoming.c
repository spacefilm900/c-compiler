/* A GNU C empty struct is passed byval and uses no argument register, so
   the next integer argument still arrives in the first integer register
   (or the second, after an sret pointer). Writing the byval address into
   a leaf home must not overwrite that incoming integer
   (tests/gnu/20_zero_size_records.c). */
int printf(const char *, ...);
struct E { char none[0]; };

static int take(struct E e, int k)
{
    (void)e;
    return k;
}

static int between(int a, struct E e, int b)
{
    (void)e;
    return a * 10 + b;
}

static struct E pass(struct E e, int k)
{
    (void)e;
    printf("k=%d\n", k);
    return e;
}

int main(void)
{
    struct E e = {};
    struct E f = pass(e, 3);
    printf("%d %d\n", take(e, 7), between(4, f, 5));
    return 0;
}
