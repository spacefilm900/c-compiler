/* Shapes of unions with unsized arrays, for comparing layouts between hcc
 * and Microsoft's compiler (scripts/ci-windows-library.sh layout).
 * This file is part of this repository (MIT licence). */
typedef struct elem { int v; void *p; } elem;
typedef struct e3 { char v[3]; } e3;
typedef struct e12 { int v[3]; } e12;
typedef struct e24 { int v[6]; } e24;
typedef struct __declspec(align(16)) e16a { int v; } e16a;
typedef union only1 { char a[]; char b[]; } only1;
typedef union only2 { short a[]; } only2;
typedef union only4 { int a[]; char b[]; } only4;
typedef union only8 { elem a[]; double b[]; } only8;
typedef union onlyd { double a[]; } onlyd;
typedef union onlyq { void *a[]; char b[]; } onlyq;
typedef union only3 { e3 a[]; } only3;
typedef union only24 { e24 a[]; double b[]; } only24;
typedef union mixed1 { long long a[]; char c; } mixed1;
typedef union mixed2 { char c; int a[]; short s; } mixed2;
typedef union mixed3 { e24 a[]; char c; } mixed3;
typedef union mixed4 { int c; e12 a[]; } mixed4;
typedef union mixed5 { char a[]; e12 c; } mixed5;
typedef union mixed6 { e3 a[]; short c; } mixed6;
typedef struct outer8 { int v; int n; union { elem a[]; double b[]; }; } outer8;
typedef struct outer1 { char c; union { char a[]; }; } outer1;
typedef struct outer4 { char c; union { int a[]; } inner; } outer4;
typedef struct gap8 { long long c; int n; union { double a[]; char b[]; }; } gap8;
typedef struct odd { char n; union { e24 a[]; }; } odd;
typedef struct nested { char c; union { only8 u; char d; } inner; } nested;
#pragma pack(push, 1)
typedef union pack1 { double a[]; char b[]; } pack1;
typedef struct pack1o { char c; union { elem a[]; int b[]; }; } pack1o;
#pragma pack(pop)
#pragma pack(push, 2)
typedef union pack2 { e12 a[]; double b[]; } pack2;
typedef struct pack2o { char c; union { double a[]; }; } pack2o;
#pragma pack(pop)
#pragma pack(push, 4)
typedef struct pack4o { char c; union { elem a[]; char b[]; }; } pack4o;
#pragma pack(pop)
typedef union __declspec(align(16)) al16 { int a[]; } al16;
typedef union al16e { e16a a[]; char b[]; } al16e;
typedef union al16m { __declspec(align(16)) int a[]; char b[]; } al16m;
typedef union al32m { _Alignas(32) char a[]; e12 b[]; } al32m;
typedef struct alo { char c; union { e16a a[]; }; } alo;
