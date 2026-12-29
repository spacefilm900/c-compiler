/*
 * Stand-in for <strings.h>, which Microsoft's C runtime does not have, in
 * the MSVC build of One True AWK. This file is part of this repository
 * (MIT licence).
 */
#ifndef HCC_AWK_STRINGS_H
#define HCC_AWK_STRINGS_H
#include <string.h>

#define strcasecmp _stricmp
#define strncasecmp _strnicmp
#endif
