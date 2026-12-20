/* M48 (-O2): broader inlining, sibling tail calls, addressing-mode chains,
 * power-of-two shift-add indexing, RMW memory ops and load-ext-cmp fusion.
 * Header-free (no #include). */

extern int printf(const char *, ...);

struct Node {
    unsigned char flags;
    unsigned char tag;
    unsigned short hdr;
    int extra;
    long items[8];
};

struct Elem16 {
    long a;
    long b;
};

__attribute__((noinline))
static int add_pair(int a, int b) {
    return a * 3 + b * 7;
}

__attribute__((noinline))
static int direct_tail(int a, int b) {
    return add_pair(b + 1, a + 2);
}

typedef void (*cb_fn)(struct Node *, int);

__attribute__((noinline))
static void slow_cb(struct Node *n, int v) {
    n->extra += v * 5;
}

__attribute__((noinline))
static void indirect_tail_fastpath(struct Node *n, cb_fn cb, int v) {
    if (n->hdr != 0) {
        return;
    }
    n->flags |= 2;
    cb(n, v);
}

/* Negative TCO test: local address escapes into callee. */
__attribute__((noinline))
static int read_ptr(int *p) {
    return *p * 11 + 3;
}

__attribute__((noinline))
static int non_tail_alloca_escape(int x) {
    int local = x + 4;
    return read_ptr(&local);
}

/* Negative TCO test: > 6 GP args (stack arguments). */
__attribute__((noinline))
static int sum7(int a, int b, int c, int d, int e, int f, int g) {
    return a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g;
}

__attribute__((noinline))
static int non_tail_stack_args(int x) {
    return sum7(x, x + 1, x + 2, x + 3, x + 4, x + 5, x + 6);
}

/* Addressing-mode chain + *16 indexing + RMW ops. */
__attribute__((noinline))
static long read_chain(struct Node *n, long idx) {
    return n->items[idx];
}

__attribute__((noinline))
static long sum_elem16(struct Elem16 *arr, int n) {
    long s = 0;
    for (int i = 0; i < n; i++) {
        s += arr[i].a ^ arr[i].b;
    }
    return s;
}

__attribute__((noinline))
static void rmw_ops(struct Node *n, struct Elem16 **top, volatile int *vp) {
    n->flags |= 4;
    n->flags &= (unsigned char)~1;
    n->tag ^= 0x55;
    n->hdr += 3;
    n->extra -= 9;
    *top -= 1;
    *vp = *vp + 1;
}

static unsigned int small_hash(unsigned int h, unsigned int v) {
    h ^= v + 0x9e3779b9u + (h << 6) + (h >> 2);
    return h;
}

int main(void) {
    struct Node n;
    n.flags = 1;
    n.tag = 0x0f;
    n.hdr = 0;
    n.extra = 100;
    for (int i = 0; i < 8; i++) {
        n.items[i] = (long)(i + 1) * 1000;
    }

    int t1 = direct_tail(10, 20);
    indirect_tail_fastpath(&n, slow_cb, 7);
    n.hdr = 5;
    indirect_tail_fastpath(&n, slow_cb, 99); /* fast path: must not call slow_cb */

    int t2 = non_tail_alloca_escape(12);
    int t3 = non_tail_stack_args(3);

    struct Elem16 arr[4];
    for (int i = 0; i < 4; i++) {
        arr[i].a = (long)(i + 1) * 17;
        arr[i].b = (long)(i + 1) * 31;
    }
    struct Elem16 *top = &arr[3];
    volatile int v = 41;
    rmw_ops(&n, &top, &v);

    long c1 = read_chain(&n, 5);
    long c2 = sum_elem16(arr, 4);

    unsigned int h = 0x12345678u;
    for (unsigned int i = 0; i < 16; i++) {
        h = small_hash(h, i);
        h = small_hash(h, i * 3 + 1);
    }

    printf("%d %d %d %u %u %u %d %ld %ld %ld %d %u\n",
           t1, t2, t3,
           (unsigned)n.flags, (unsigned)n.tag, (unsigned)n.hdr, n.extra,
           (long)(top - arr), c1, c2, (int)v, h);
    return 0;
}
