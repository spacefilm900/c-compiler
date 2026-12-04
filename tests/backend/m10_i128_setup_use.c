/* An i128 argument occupies two ABI registers. A later integer that
   lives in one of those registers must be evicted before the pair is
   loaded, or the integer is overwritten (abi_fuzz own-O1 seed 492:
   f1.p6 received the high half of p3). Seed 131 is the same class. */
#include <stdio.h>
#include <stdarg.h>
#define I128(x) (unsigned long long)((unsigned __int128)(x) >> 64), (unsigned long long)(x)
typedef struct { int b0 : 6; unsigned short a1[1]; unsigned __int128 m2; } S0;
typedef struct { short a0[1]; char m1; } S1;
typedef struct { char m0; char a1[3]; char m2; int m3; __int128 a4[1]; } S2;
typedef struct { double x, y; } H4i;
typedef struct { H4i p; double f0; } H3;
typedef struct { float f0; } H4;
typedef struct { float m0; unsigned b1 : 11; } S5;
typedef struct { long m0; double m1; unsigned __int128 m2; } S7;
typedef struct { long m0; unsigned long long a1[1]; long double m2; S7 s3; short m4; } S6;
typedef struct { float m0; } S8;
typedef struct { unsigned short m0; } S9;
typedef struct { long double a[2]; } H10;
typedef struct { double a[2]; } H11;
typedef struct { int m0; float m1; } S12;
S0 f0(unsigned char p0, S1 p1, long double p2, S2 p3, int p4);
H3 f1(char p0, H4 p1, S5 p2, unsigned __int128 p3, S6 p4, S8 p5, S9 p6, H10 p7, short p8, H11 p9);
double f2(S12 p0, char p1);

int main(void) {
  unsigned char a0_0 = 87;
  S1 a0_1 = {-13373, -42};
  long double a0_2 = 123.0625L;
  S2 a0_3 = {-30, -58, -8, -71, 63, 283104667, (__int128)(((unsigned __int128)17220553216108413087ull << 64) | 16957411761239136643ull)};
  int a0_4 = -2057935984;
  S0 r0 = f0(a0_0, a0_1, a0_2, a0_3, a0_4);
  printf("f0.ret %d %u %llx:%llx\n", r0.b0, (unsigned)(r0.a1[0]), I128(r0.m2));
  char a1_0 = 55;
  H4 a1_1 = {3.0f};
  S5 a1_2 = {123.0625f, 1657};
  unsigned __int128 a1_3 = (unsigned __int128)(((unsigned __int128)9013531872290894882ull << 64) | 10265585912649194046ull);
  S6 a1_4 = {-4610254916142774500L, 17402829533402324875ull, -1.25L, 1219822817532910149L, 0.5, (unsigned __int128)(((unsigned __int128)13629735193619412073ull << 64) | 9056115750027157561ull), 4441};
  S8 a1_5 = {0.5f};
  S9 a1_6 = {18605};
  H10 a1_7 = {-0.0075L, -0.0075L};
  short a1_8 = -24103;
  H11 a1_9 = {-1.25, 3.0};
  H3 r1 = f1(a1_0, a1_1, a1_2, a1_3, a1_4, a1_5, a1_6, a1_7, a1_8, a1_9);
  printf("f1.ret %a %a %a\n", r1.p.x, r1.p.y, r1.f0);
  S12 a2_0 = {-1999682709, -0.0075f};
  char a2_1 = -13;
  double r2 = f2(a2_0, a2_1);
  printf("f2.ret %a\n", r2);
  return 0;
}
