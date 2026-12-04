/* An i128 argument occupies two ABI registers. A later integer that
   lives in one of those registers must be evicted before the pair is
   loaded, or the integer is overwritten (abi_fuzz own-O1 seed 492:
   f1.p6 received the high half of p3). Seed 131 is the same class. */
int printf(const char *, ...);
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

S0 f0(unsigned char p0, S1 p1, long double p2, S2 p3, int p4) {
  printf("f0.p0 %u\n", (unsigned)(p0));
  printf("f0.p1 %d %d\n", (int)(p1.a0[0]), (int)(p1.m1));
  printf("f0.p2 %La\n", p2);
  printf("f0.p3 %d %d %d %d %d %d %llx:%llx\n", (int)(p3.m0), (int)(p3.a1[0]), (int)(p3.a1[1]), (int)(p3.a1[2]), (int)(p3.m2), p3.m3, (unsigned long long)((unsigned __int128)(p3.a4[0]) >> 64), (unsigned long long)(p3.a4[0]));
  printf("f0.p4 %d\n", p4);
  S0 r = {15, 62832, (unsigned __int128)(((unsigned __int128)14014458874674527308ull << 64) | 1301962356471434547ull)};
  return r;
}
H3 f1(char p0, H4 p1, S5 p2, unsigned __int128 p3, S6 p4, S8 p5, S9 p6, H10 p7, short p8, H11 p9) {
  printf("f1.p0 %d\n", (int)(p0));
  printf("f1.p1 %a\n", (double)(p1.f0));
  printf("f1.p2 %a %u\n", (double)(p2.m0), (unsigned)(p2.b1));
  printf("f1.p3 %llx:%llx\n", (unsigned long long)((unsigned __int128)(p3) >> 64), (unsigned long long)(p3));
  printf("f1.p4 %ld %llu %La %ld %a %llx:%llx %d\n", p4.m0, p4.a1[0], p4.m2, p4.s3.m0, p4.s3.m1, (unsigned long long)((unsigned __int128)(p4.s3.m2) >> 64), (unsigned long long)(p4.s3.m2), (int)(p4.m4));
  printf("f1.p5 %a\n", (double)(p5.m0));
  printf("f1.p6 %u\n", (unsigned)(p6.m0));
  printf("f1.p7 %La %La\n", p7.a[0], p7.a[1]);
  printf("f1.p8 %d\n", (int)(p8));
  printf("f1.p9 %a %a\n", p9.a[0], p9.a[1]);
  H3 r = {3.0, 123.0625, -0.0075};
  return r;
}
double f2(S12 p0, char p1) {
  printf("f2.p0 %d %a\n", p0.m0, (double)(p0.m1));
  printf("f2.p1 %d\n", (int)(p1));
  double r = -0.0075;
  return r;
}
