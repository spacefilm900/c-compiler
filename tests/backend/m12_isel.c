int printf(const char *, ...);

int add(int a, int b) { return a + b; }

int lt(int a, int b) { return a < b ? 1 : 0; }

int load(int *p) { return *p; }

int load_off(int *p) { return p[3]; }

double fadd(double a, double b) { return a + b; }

double fsum(double *p, int n) {
    double s = 0.0;
    int i;
    for (i = 0; i < n; i++) {
        s = s + p[i];
    }
    return s;
}


/* The own-O1 fused compare of a reloaded pointer against the end of
   a global array (as in GCC torture pr69691.c). A TEMP home of one
   operand must not be evicted at the delayed icmp and then reused
   for both sides of the cmp at the branch. */
struct S { char a[10]; struct S *b[31]; };
struct S r[7], *r2 = r;

__attribute__((noinline)) int past_end(void) {
    struct S *p = r2 + 1;
    r2 = p;
    return r2 == &r[7];
}

int main(void) {

    int a[4];
    double d[4];
    a[0] = 10;
    a[1] = 20;
    a[2] = 30;
    a[3] = 40;
    d[0] = 1.0;
    d[1] = 2.0;
    d[2] = 3.0;
    d[3] = 4.0;
    printf("%d\n", add(2, 3));
    printf("%d\n", lt(1, 2));
    printf("%d\n", lt(2, 1));
    printf("%d\n", load(a));
    printf("%d\n", load_off(a));
    printf("%.2f\n", fadd(1.5, 2.25));
    printf("%.2f\n", fsum(d, 4));
    r2 = r;
    printf("%d\n", past_end());
    r2 = &r[6];
    printf("%d\n", past_end());
    return 0;
}
