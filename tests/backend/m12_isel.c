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


/* SQLite sqlite3WhereEnd at own-O1: a fused null check of a pointer
   loaded in a TEMP home, with phi slot copies on the edges of the
   branch. Those copies use %rax before the compare, so the pointer
   must already have been evicted (otherwise the branch is taken on
   a clobbered value and the store writes through NULL+offset). */
struct RJ { char pad[16]; int end; };
struct Level { struct RJ *pRJ; int addrCont; };

__attribute__((noinline)) int current_addr(void) { return 7; }
__attribute__((noinline)) int make_label(void) { return 3; }

int null_ptr_loop(struct Level *levels, int n) {
    int i, acc = 0;
    for (i = n - 1; i >= 0; i--) {
        struct Level *pLevel = &levels[i];
        if (pLevel->pRJ) {
            acc += pLevel->addrCont;
            pLevel->addrCont = make_label();
            pLevel->pRJ->end = current_addr();
        }
    }
    return acc;
}


__attribute__((noinline)) void atomic_field(_Atomic int *p, int v) {
    *p = v;
}

struct AtomicField { int a; _Atomic int b; };

__attribute__((noinline)) void atomic_in_struct(struct AtomicField *p, int v) {
    p->b = v;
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
    {
        struct Level levels[3] = {{0, 10}, {0, 20}, {0, 30}};
        struct RJ rj;
        rj.end = 0;
        printf("%d\n", null_ptr_loop(levels, 3));
        levels[1].pRJ = &rj;
        printf("%d\n", null_ptr_loop(levels, 3));
        printf("%d\n", rj.end);
    }
    {
        _Atomic int x = 0;
        struct AtomicField s = {1, 0};
        atomic_field(&x, 42);
        atomic_in_struct(&s, 99);
        printf("%d\n", x);
        printf("%d\n", s.b);
    }
    return 0;
}
