/* An unused call result must not take the home of a value that is still
   live across the call. Coalescing a phi with an incoming argument can
   put that value in %rdi; the result also prefers a leaf home. Restoring
   the saved value would then be skipped and `return v` would yield the
   call's result instead (tests/hosted/08_threads.c, worker). */
int printf(const char *, ...);

__attribute__((noinline)) static int g(void)
{
    return 0;
}

__attribute__((noinline)) static int f(int n)
{
    int v = n ? n : 0;
    g();
    return v;
}

int main(void)
{
    volatile int n = 2;
    int r = f(n);
    printf("%d\n", r);
    return r == 2 ? 0 : 1;
}
