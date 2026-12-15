/* M38: a phi's register chosen over all of its incoming edges together.
   At own -O1, pick's phi takes the register its three cold-arm values
   share (60% of the flow) rather than the one value of the hottest pair
   (40%, carried on two arms). In rows, the loop counter's phi now shares
   a callee-saved register with its start value (pair by pair, M37 kept
   it in a caller-saved register stored and reloaded round the memcpy on
   every iteration), and the source row's phi and its start value move
   together into a register neither had. The choice never changes the
   result.
   Header-free: printf and memcpy only. */
int printf(const char *, ...);
void *memcpy(void *, const void *, unsigned long);

static unsigned long h = 1469598103934665603ul;
static void mix(unsigned long x) { h = (h ^ x) * 1099511628211ul; }

/* x is stored on the three arms that do not return it, so it is live
   with y, z and u; they share one register. */
__attribute__((noinline)) long pick(long a, long b, int k, long *m) {
    long x = a * 3 + 1, p;
    switch (k) {
    case 0: p = x; break;
    case 1: p = x; break;
    case 2: { long y = b + 5; *m = x; p = y; break; }
    case 3: { long z = b - 7; *m = x; p = z; break; }
    default: { long u = b + 11; *m = x; p = u; break; }
    }
    return p;
}

static unsigned char src[320 * 40], dst[400 * 40];
static unsigned char *src_buffer, *dest_buffer;
static int dest_pitch = 400;

/* DOOM's I_Scale1x (i_scale.c): two row pointers and a counter advance
   round a loop that calls memcpy, so their phis need callee-saved
   homes. */
__attribute__((noinline)) int rows(int x1, int y1, int x2, int y2) {
    unsigned char *bufp, *screenp;
    int y;
    int w = x2 - x1;
    bufp = src_buffer + y1 * 320 + x1;
    screenp = dest_buffer + y1 * dest_pitch + x1;
    for (y = y1; y < y2; ++y) {
        memcpy(screenp, bufp, w);
        screenp += dest_pitch;
        bufp += 320;
    }
    return 1;
}

int main(void) {
    long m = 0, s = 0;
    for (int i = 0; i < 1000; i++) {
        s += pick(i, i * 7 + 1, i % 5, &m);
        mix((unsigned long)s);
        mix((unsigned long)m);
    }
    src_buffer = src;
    dest_buffer = dst;
    for (int i = 0; i < 320 * 40; i++)
        src[i] = (unsigned char)(i * 31 + 7);
    for (int r = 0; r < 5; r++) {
        rows(r * 9, r * 3, 300 + r, 20 + r * 4);
        for (int i = 0; i < 400 * 40; i++)
            mix(dst[i]);
    }
    printf("%lu\n", h);
    return 0;
}
