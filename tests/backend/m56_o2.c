/* M56 -O2 tests: multi-use lea folding across branches/calls (lea_fold_multi_o2)
 * and hoisted loop-invariant symbol address pinning (hoist_addr_pin_o2).
 * Header-free.
 */

int printf(const char *, ...);

struct Item {
    long a;
    long b;
    long c;
    struct Item *next;
};

static unsigned int lut[256];
static int g_scale = 2;

__attribute__((noinline))
long multi_branch_sum(const struct Item *arr, long idx, int mode) {
    const struct Item *p = &arr[idx];
    if (mode == 0) {
        return p->a + p->b;
    }
    if (mode == 1) {
        return p->b * 3 + p->c;
    }
    return p->a + p->c;
}

__attribute__((noinline))
long walk_list_redef(struct Item *head) {
    long sum = 0;
    struct Item *p = head;
    while (p) {
        sum += p->a + p->b;
        p = p->next;
    }
    return sum;
}

__attribute__((noinline))
long helper_side(long x) {
    return x * 7 + 3;
}

__attribute__((noinline))
long across_call_store(struct Item *arr, long idx, long v) {
    struct Item *p = &arr[idx];
    long r = helper_side(v);
    p->a = r;
    p->b = r + 1;
    return p->a + p->b;
}

__attribute__((noinline))
void transform_with_lut(unsigned int *dst, const unsigned char *src, int n) {
    for (int i = 0; i < n; i++) {
        unsigned int c = lut[*src++];
        if (g_scale < 0) {
            helper_side(i);
            continue;
        }
        unsigned int r = ((c >> 16) & 0xffU) * 3U;
        unsigned int g = ((c >> 8) & 0xffU) * 5U;
        unsigned int b = (c & 0xffU) * 7U;
        unsigned int out = r ^ g ^ b;
        for (int k = 0; k < g_scale; k++) {
            *dst++ = out + (unsigned int)k;
        }
    }
}

int main(void) {
    for (int i = 0; i < 256; i++) {
        lut[i] = (unsigned int)(i * 0x010203U + 0x112233U);
    }

    struct Item items[4];
    for (int i = 0; i < 4; i++) {
        items[i].a = i * 10 + 1;
        items[i].b = i * 10 + 2;
        items[i].c = i * 10 + 3;
        items[i].next = (i + 1 < 4) ? &items[i + 1] : (struct Item *)0;
    }

    long acc = 0;
    acc += multi_branch_sum(items, 2, 0);
    acc += multi_branch_sum(items, 1, 1);
    acc += multi_branch_sum(items, 3, 2);
    acc += walk_list_redef(&items[0]);
    acc += across_call_store(items, 1, 9);
    /* Read back every stored field, plus the neighbouring items, so a store
     * through a wrong address changes the checksum. */
    for (int i = 0; i < 4; i++) {
        acc += items[i].a * 3 + items[i].b * 5 + items[i].c * 7;
    }

    unsigned char in[16];
    unsigned int out[32];
    for (int i = 0; i < 16; i++) {
        in[i] = (unsigned char)((i * 17 + 5) & 255);
    }
    transform_with_lut(out, in, 16);
    for (int i = 0; i < 32; i++) {
        acc += (long)(out[i] & 0xffffU);
    }

    printf("%ld\n", acc);
    return 0;
}
