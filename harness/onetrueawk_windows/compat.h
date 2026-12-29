/*
 * The POSIX calls One True AWK uses and the Windows C runtime lacks, for
 * the Windows build in harness/run_onetrueawk.py. This file is part of
 * this repository (MIT licence). Every AWK source is compiled after it,
 * in Clang's build and in hcc's.
 */
#include <stdio.h>
#include <stdnoreturn.h>

long hcc_awk_random(void);
void hcc_awk_srandom(unsigned int seed);
#define random hcc_awk_random
#define srandom hcc_awk_srandom
