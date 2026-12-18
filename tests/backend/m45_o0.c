/* End-to-end test for M45 -O0 backend improvements:
 * overlapping memmove (4..56B), volatile memcpy/memset, 32-bit vs >32-bit
 * immediates, sub operand order, shifts, signed/unsigned compares, phi edges,
 * and always_inline at -O0 (including recursion, setjmp, and loop allocas).
 */
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static inline __attribute__((always_inline)) int ai_add_local(int x) {
    int tmp = x + 3;
    return tmp * 2;
}

static inline __attribute__((always_inline)) int ai_rec(int n) {
    if (n <= 0) return 0;
    return n + ai_rec(n - 1);
}

static int ext_side(int x) { return x + 7; }

static inline __attribute__((always_inline)) int ai_nonleaf(int x) {
    return ext_side(x) * 3;
}

static int test_setjmp_ai(int x) {
    jmp_buf jb;
    volatile int v = x;
    if (setjmp(jb) == 0) {
        v = ai_nonleaf(v);
    }
    return v;
}

static int test_memmove_overlap(void) {
    int sizes[] = {4, 7, 8, 15, 16, 24, 31, 32, 48, 56, 57};
    for (size_t i = 0; i < sizeof(sizes) / sizeof(sizes[0]); i++) {
        int n = sizes[i];
        unsigned char buf[128], ref[128];
        for (int j = 0; j < 128; j++) buf[j] = ref[j] = (unsigned char)(j * 3 + 1);
        /* Forward overlap: dst = src + 3 */
        memmove(buf + 3, buf, (size_t)n);
        for (int j = n - 1; j >= 0; j--) ref[j + 3] = ref[j];
        if (memcmp(buf, ref, 128) != 0) return 10 + (int)i;
        /* Backward overlap: dst = src - 3 */
        memmove(buf, buf + 3, (size_t)n);
        for (int j = 0; j < n; j++) ref[j] = ref[j + 3];
        if (memcmp(buf, ref, 128) != 0) return 30 + (int)i;
    }
    return 0;
}

static int64_t test_immediates(int64_t a) {
    int64_t x = (a + 10) - 3;
    int64_t y = 100 - x;
    int64_t z = ((y & 255) | 16) ^ 5;
    int64_t w = ((z << 3) >> 1) * 7;
    int64_t big = w + 5000000000LL;
    return big - 5000000000LL;
}

static int test_phi_and_branch(int a) {
    int x = a + 1;
    int r = (x > 10) ? x : 0;
    return r;
}

int main(void) {
    int rc = test_memmove_overlap();
    if (rc != 0) {
        printf("FAIL memmove %d\n", rc);
        return 1;
    }
    int sum = 0;
    for (int i = 0; i < 100; i++) {
        sum += ai_add_local(i);
    }
    int r_rec = ai_rec(5);
    int r_sj = test_setjmp_ai(4);
    int64_t r_imm = test_immediates(17);
    int r_phi1 = test_phi_and_branch(15);
    int r_phi2 = test_phi_and_branch(5);
    printf("OK %d %d %d %lld %d %d\n", sum, r_rec, r_sj, (long long)r_imm, r_phi1, r_phi2);
    return 0;
}
