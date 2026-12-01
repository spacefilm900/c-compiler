# Own back end programs (PLAN.md step 18)

Hand-written C programs for the own back end's milestone gates
(docs/BACKEND_DESIGN.md, section 14). `tests/backend_programs.rs` builds
each one with `hcc --backend=own --link` and with the system C compiler
(`$HCC_CC`, else `cc`, as a black-box oracle), runs both, and requires the
same exit status and output. The M1 programs print through `putchar`,
each with its own copy of the same small number printers (the tests take
no headers), so they need no string constants or global variables.

- `m1_*.c`: milestone M1 (integer and pointer code in functions).
- `m2_*.c`: milestone M2 (global variables, string constants and static
  initializers; these may call `printf`). `m2_units_main.c` and
  `m2_units_lib.c` are one program of two translation units.
- `m3_abi_def.c` and `m3_abi_use.c`: milestone M3 (the calling
  convention). Each half is built by the own back end and by `cc`, and
  all four combinations must print the same.
- `m4_float_def.c` and `m4_float_use.c`: milestone M4 (`float`, `double`,
  `long double` and `__int128` across the calling convention, NaN
  comparisons and conversions), linked the same four ways.
