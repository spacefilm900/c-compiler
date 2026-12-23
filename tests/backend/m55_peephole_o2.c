/* M55: -O2 peephole cleanups (lea_fold_labels_o2, ret_copy_sink_o2, commute_copy_o2). */
extern int printf(const char *, ...);

typedef struct Node {
    struct Node *next;
    unsigned long long val;
    unsigned char tag;
    unsigned char pad[7];
} Node;

typedef struct {
    unsigned long long lo;
    unsigned long long hi;
} Pair16;

/* lea_fold_labels_o2 + ret_copy_sink_o2: negative offset load + mask before ret. */
__attribute__((noinline))
int extract_prev_tag(const Node *p) {
    const Node *q = p - 1;
    return (int)(q->tag & 0x0fu);
}

/* lea_fold_labels_o2: offset load across a fall-through block label. */
__attribute__((noinline))
unsigned long long load_across_label(const Node *p, int flag) {
    unsigned long long acc = 0;
    if (flag) {
        const Node *q = p - 1;
        acc = q->val;
    }
    return acc ^ 0x55aaULL;
}

/* ret_copy_sink_o2: two-operand ALU chain with pure producer vs live-in across branch. */
__attribute__((noinline))
unsigned int chain_with_branch(const Node *p, int cond) {
    unsigned int x = (unsigned int)p->tag;
    if (cond) {
        x = (unsigned int)(p->val & 0xffu);
    }
    return (x & 0x3fu) | 0x40u;
}

/* ret_copy_sink_o2: chain where intermediate steps read the same register. */
__attribute__((noinline))
unsigned long long chase_and_mix(const Node *p) {
    const Node *q = p->next;
    unsigned long long v = q->val;
    v = (v + v) ^ 0x1234ULL;
    return v;
}

/* ret_copy_sink_o2: partial-width byte update must not lose upper bits. */
__attribute__((noinline))
unsigned int partial_width_update(unsigned int x, unsigned char b) {
    unsigned int v = x;
    unsigned char *bp = (unsigned char *)&v;
    bp[0] = b;
    return v;
}

/* ABI guard: 16-byte struct return uses both %rax and %rdx at ret. */
__attribute__((noinline))
Pair16 return_pair_dup(const Node *p) {
    const Node *q = p - 1;
    unsigned long long v = q->val;
    Pair16 out;
    out.lo = v;
    out.hi = v;
    return out;
}

/* ABI guard: 16-byte struct return with computed %rax and %rdx. */
__attribute__((noinline))
Pair16 return_pair_calc(const Node *p, unsigned long long k) {
    const Node *q = p - 1;
    Pair16 out;
    out.lo = (q->val ^ k) + (unsigned long long)q->tag;
    out.hi = (unsigned long long)(q->val + k);
    return out;
}

/* Volatile guard: volatile load masked before return. */
__attribute__((noinline))
unsigned int volatile_masked(const volatile unsigned int *vp) {
    return (*vp) & 0x1fu;
}

/* commute_copy_o2: commutative 64-bit ALU updates + non-commutative sub check. */
__attribute__((noinline))
unsigned long long commute_mix(const unsigned long long *a, int n, unsigned long long seed) {
    unsigned long long x = seed;
    unsigned long long y = seed ^ 0x9e3779b97f4a7c15ULL;
    for (int i = 0; i < n; i++) {
        unsigned long long v = a[i];
        x = (v ^ x) + 1ULL;
        y = (v + y) ^ (v & x);
        x = (v | x) ^ (y * 3ULL);
        /* Non-commutative subtraction: order matters. */
        y = v - y;
    }
    return x ^ y;
}

int main(void) {
    Node nodes[3];
    nodes[0].next = &nodes[1];
    nodes[0].val = 0x1122334455667788ULL;
    nodes[0].tag = 0xab;
    nodes[1].next = &nodes[2];
    nodes[1].val = 0x8877665544332211ULL;
    nodes[1].tag = 0xcd;
    nodes[2].next = &nodes[0];
    nodes[2].val = 0x0102030405060708ULL;
    nodes[2].tag = 0xef;

    int t1 = extract_prev_tag(&nodes[1]);
    int t2 = extract_prev_tag(&nodes[2]);
    unsigned long long l1 = load_across_label(&nodes[1], 1);
    unsigned long long l0 = load_across_label(&nodes[1], 0);
    unsigned int c0 = chain_with_branch(&nodes[0], 0);
    unsigned int c1 = chain_with_branch(&nodes[0], 1);
    unsigned long long ch = chase_and_mix(&nodes[0]);
    unsigned int pw = partial_width_update(0x12345678u, 0x9au);
    Pair16 p1 = return_pair_dup(&nodes[1]);
    Pair16 p2 = return_pair_calc(&nodes[2], 0xdeadbeefcafebabeULL);
    volatile unsigned int vol = 0x1234567bu;
    unsigned int vm = volatile_masked(&vol);

    unsigned long long data[6] = {
        0x1020304050607080ULL,
        0xfedcba9876543210ULL,
        0x0011223344556677ULL,
        0x8899aabbccddeeffULL,
        0x55555555aaaaaaaaULL,
        0x123456789abcdef0ULL
    };
    unsigned long long cm = commute_mix(data, 6, 0x42ULL);

    printf("%d %d %llu %llu %u %u %llu %u %llu %llu %llu %llu %u %llu\n",
           t1, t2, l1, l0, c0, c1, ch, pw, p1.lo, p1.hi, p2.lo, p2.hi, vm, cm);
    return 0;
}
