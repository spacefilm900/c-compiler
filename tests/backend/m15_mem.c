/* M15: small llvm.memcpy/memmove/memset copied inline at -O1 (memops.rs): every size class, overlapping memmove in both directions, struct copies just under and over the limits. */
#include <stdio.h>
#include <string.h>
struct S24 { int a, b, c; long d; };
struct S56 { long x[7]; };
struct S3 { char c[3]; };
struct S60 { char c[60]; };
struct S64 { long x[8]; };
struct S24 g24 = {1, 2, 3, 4};
__attribute__((noinline)) void cp24(struct S24 *p) { *p = g24; }
__attribute__((noinline)) void cp56(struct S56 *d, struct S56 *s) { *d = *s; }
__attribute__((noinline)) void cp3(struct S3 *d, struct S3 *s) { *d = *s; }
__attribute__((noinline)) void cp60(struct S60 *d, struct S60 *s) { *d = *s; }
__attribute__((noinline)) void cp64(struct S64 *d, struct S64 *s) { *d = *s; }
__attribute__((noinline)) void mv(char *d, const char *s, int which) {
  switch (which) {
  case 1: __builtin_memmove(d, s, 1); break;
  case 3: __builtin_memmove(d, s, 3); break;
  case 7: __builtin_memmove(d, s, 7); break;
  case 13: __builtin_memmove(d, s, 13); break;
  case 24: __builtin_memmove(d, s, 24); break;
  case 31: __builtin_memmove(d, s, 31); break;
  case 47: __builtin_memmove(d, s, 47); break;
  case 56: __builtin_memmove(d, s, 56); break;
  case 57: __builtin_memmove(d, s, 57); break;
  }
}
__attribute__((noinline)) void cpy(char *d, const char *s, int which) {
  switch (which) {
  case 5: __builtin_memcpy(d, s, 5); break;
  case 17: __builtin_memcpy(d, s, 17); break;
  case 33: __builtin_memcpy(d, s, 33); break;
  case 64: __builtin_memcpy(d, s, 64); break;
  case 65: __builtin_memcpy(d, s, 65); break;
  }
}
__attribute__((noinline)) void set(char *d, int c, int which) {
  switch (which) {
  case 1: __builtin_memset(d, 0, 1); break;
  case 6: __builtin_memset(d, 0xab, 6); break;
  case 19: __builtin_memset(d, c, 19); break;
  case 40: __builtin_memset(d, 0, 40); break;
  case 64: __builtin_memset(d, c, 64); break;
  }
}
static unsigned h(const char *b, int n) { unsigned x = 5381; for (int i = 0; i < n; i++) x = x * 33 + (unsigned char)b[i]; return x; }
int main(void) {
  char buf[200];
  int sizes[] = {1, 3, 7, 13, 24, 31, 47, 56, 57};
  for (int k = 0; k < 9; k++)
    for (int off = -9; off <= 9; off++) {
      for (int i = 0; i < 200; i++) buf[i] = (char)(i * 7 + 1);
      mv(buf + 70 + off, buf + 70, sizes[k]);
      printf("%u ", h(buf, 200));
    }
  printf("\n");
  int cs[] = {5, 17, 33, 64, 65};
  for (int k = 0; k < 5; k++) { for (int i = 0; i < 200; i++) buf[i] = (char)i; cpy(buf + 100, buf + 1, cs[k]); printf("%u ", h(buf, 200)); }
  int ss[] = {1, 6, 19, 40, 64};
  for (int k = 0; k < 5; k++) { for (int i = 0; i < 200; i++) buf[i] = (char)i; set(buf + 3, 0x5c, ss[k]); printf("%u ", h(buf, 200)); }
  printf("\n");
  struct S24 a; cp24(&a); printf("%d %d %d %ld\n", a.a, a.b, a.c, a.d);
  struct S56 s56 = {{1,2,3,4,5,6,7}}, d56; cp56(&d56, &s56); printf("%ld %ld\n", d56.x[0], d56.x[6]);
  cp56(&s56, &s56); printf("%ld\n", s56.x[3]);
  struct S3 s3 = {{'a','b','c'}}, d3; cp3(&d3, &s3); printf("%c%c%c\n", d3.c[0], d3.c[1], d3.c[2]);
  struct S60 s60, d60; for (int i = 0; i < 60; i++) s60.c[i] = i; cp60(&d60, &s60); printf("%u\n", h(d60.c, 60));
  struct S64 s64 = {{9,8,7,6,5,4,3,2}}, d64; cp64(&d64, &s64); printf("%ld %ld\n", d64.x[0], d64.x[7]);
  return 0;
}
