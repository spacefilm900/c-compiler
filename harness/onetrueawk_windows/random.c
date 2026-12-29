/*
 * random() and srandom() for the Windows build of One True AWK: values in
 * [0, 2^31) from a 64-bit linear congruential generator with Knuth's MMIX
 * multiplier. This file is part of this repository (MIT licence).
 */
static unsigned long long state = 1;

void hcc_awk_srandom(unsigned int seed)
{
    state = seed;
}

long hcc_awk_random(void)
{
    state = state * 6364136223846793005ULL + 1442695040888963407ULL;
    return (long)((state >> 33) & 0x7fffffffULL);
}
