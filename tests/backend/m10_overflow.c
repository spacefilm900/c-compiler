/* An i128 icmp uses %r8 and %r9 as scratches. A flag still live across
   that compare must not live in either register (0 * LONG_MIN into an
   unsigned char must report no overflow; similarly a product that fits
   an unsigned type). */
int printf(const char *, ...);

int main(void)
{
    unsigned char uc;
    unsigned u;
    unsigned long ul;
    int o;

    o = __builtin_mul_overflow(0, -9223372036854775807L - 1, &uc);
    printf("zero-min-uchar %u %d\n", uc, o);

    o = __builtin_mul_overflow(-1, -1, &u);
    printf("neg1-neg1-uint %u %d\n", u, o);

    o = __builtin_mul_overflow(-9223372036854775807L - 1, -1, &ul);
    printf("min-neg1-ulong %lu %d\n", ul, o);

    return 0;
}
