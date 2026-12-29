/* Stand-in for the x86 intrinsic headers on the MinGW-w64 target.

   MinGW-w64's <windows.h> includes compiler-provided intrinsic headers
   (GCC manual, "x86 Built-in Functions"). hcc has no SIMD intrinsics. When
   a system header includes one of them and no real copy exists, hcc reads
   this text instead, so that <windows.h> can be compiled. Programs that
   use the SIMD intrinsics themselves still get an error. */
#ifndef __HCC_WINDOWS_COMPAT_H
#define __HCC_WINDOWS_COMPAT_H

#include <mm_malloc.h>

#define _mm_mfence() __builtin_ia32_mfence()
#define _mm_sfence() __builtin_ia32_sfence()
#define _mm_lfence() __builtin_ia32_lfence()
#define _mm_pause() __builtin_ia32_pause()

#endif
