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
    return 0;
}
