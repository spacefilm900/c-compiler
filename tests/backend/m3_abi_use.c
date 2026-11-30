/* Milestone M3: the caller half of the calling-convention test (see
   m3_abi_def.c). */
int printf(const char *format, ...);

struct small { char c[3]; };
struct pair { long a; int b; };
struct odd { int a; short b; char c[3]; };
struct big { long v[5]; };
struct aligned { _Alignas(16) long a; long b; char c; };
struct empty_tail { long a; char b[6]; };

long many(char a, short b, int c, long d, unsigned char e, unsigned short f,
          signed char g, short h, unsigned i, long j);
struct small get_small(int k);
int take_small(struct small s, int x);
struct pair get_pair(long a, int b);
long take_pair(int x, struct pair p, int y);
struct odd get_odd(void);
int take_odd(struct odd o);
struct empty_tail get_tail(long a);
long take_tail(struct empty_tail t);
struct big get_big(long seed);
long take_big(int a, struct big b, int c, struct aligned al, int d, int e, int f, int g, int h);
long sum_va(int n, ...);
int (*pick(int k))(struct small, int);

int main(void) {
    printf("%ld\n", many(-1, -300, 70000, -5000000000l, 200, 60000, -100, 1234, 4000000000u, 9));
    struct small s = get_small(40);
    printf("%d %d %d %d\n", s.c[0], s.c[1], s.c[2], take_small(s, 5));
    struct pair p = get_pair(-21, 8);
    printf("%ld %d %ld\n", p.a, p.b, take_pair(3, p, 4));
    struct odd o = get_odd();
    printf("%d %d %c%c%c %d\n", o.a, o.b, o.c[0], o.c[1], o.c[2], take_odd(o));
    struct empty_tail t = get_tail(1l << 40);
    printf("%ld %d %d %ld\n", t.a, t.b[0], t.b[5], take_tail(t));
    struct big b = get_big(100);
    struct aligned al = { 5, 6, 7 };
    printf("%ld %ld %ld\n", b.v[0], b.v[4], take_big(1, b, 2, al, 3, 4, 5, 6, 7));
    struct pair q = { 50, 8 };
    printf("%ld\n", sum_va(12, 1, 2l, p, b, 5, 6l, q, b, -9, 10l, p, get_big(7)));
    printf("%d\n", pick(1)(get_small(1), 2));
    return 0;
}
