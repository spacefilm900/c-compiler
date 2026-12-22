/* M52: loops and branches exercising -O2 align_o2 code layout. */

int printf(const char *fmt, ...);

static unsigned int mix(unsigned int x, int n) {
    unsigned int acc = x;
    for (int i = 0; i < n; i++) {
        if ((acc & 1u) == 0u) {
            acc = (acc >> 1) ^ 0xedb88320u;
        } else {
            acc = (acc >> 1) + (unsigned int)i * 3u;
        }
        if ((i & 3) == 0) {
            acc ^= acc << 5;
        } else if ((i & 3) == 1) {
            acc += acc >> 3;
        } else if ((i & 3) == 2) {
            acc ^= 0x9e3779b9u;
        } else {
            acc = (acc << 7) | (acc >> 25);
        }
    }
    return acc;
}

int main(void) {
    unsigned int r1 = mix(0x12345678u, 200);
    unsigned int r2 = mix(r1 ^ 0xdeadbeefu, 500);
    printf("r1=%u r2=%u\n", r1, r2);
    return 0;
}
