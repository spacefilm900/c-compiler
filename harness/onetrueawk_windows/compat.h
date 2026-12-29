/*
 * The POSIX calls One True AWK uses and the Windows C runtime lacks, for
 * the Windows build in harness/run_onetrueawk.py. This file is part of
 * this repository (MIT licence). Every AWK source is compiled after it,
 * in Clang's build and in hcc's.
 */
#include <stdio.h>
#ifdef _MSC_VER
/* After <stdnoreturn.h>, the UCRT's __declspec(noreturn) is not valid, so
 * include the system headers first. */
#include <ctype.h>
#include <errno.h>
#include <fcntl.h>
#include <io.h>
#include <limits.h>
#include <locale.h>
#include <math.h>
#include <setjmp.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <time.h>
#include <wctype.h>
#include <malloc.h>
/* Bison's generated parser calls _alloca. */
#define YYSTACK_USE_ALLOCA 0
#endif
#include <stdnoreturn.h>

long hcc_awk_random(void);
void hcc_awk_srandom(unsigned int seed);
#define random hcc_awk_random
#define srandom hcc_awk_srandom
