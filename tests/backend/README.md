# Programs for hcc's own native back-end (PLAN.md step 18)

Hand-written C programs for the milestone gates of hcc's own native back-end
(docs/BACKEND_DESIGN.md, section 14). `tests/backend_programs.rs` builds
each one with `hcc --backend=hcc --link` and with the system C compiler
(`$HCC_CC`, else `cc`, as a black-box oracle), runs both, and requires the
same exit status and output. The M1 programs print through `putchar`,
each with its own copy of the same small number printers (the tests take
no headers), so they need no string constants or global variables.

- `m1_*.c`: milestone M1 (integer and pointer code in functions).
- `m2_*.c`: milestone M2 (global variables, string constants and static
  initializers; these may call `printf`). `m2_units_main.c` and
  `m2_units_lib.c` are one program of two translation units.
- `m3_abi_def.c` and `m3_abi_use.c`: milestone M3 (the calling
  convention). Each half is built by hcc's own native back-end and by `cc`, and
  all four combinations must print the same.
- `m4_float_def.c` and `m4_float_use.c`: milestone M4 (`float`, `double`,
  `long double` and `__int128` across the calling convention, NaN
  comparisons and conversions), linked the same four ways.
- `m5_misc.c`: milestone M5 (variable-length arrays in a loop, allocas
  aligned to 32 to 128 bytes, computed goto through a static table, the
  bit and byte-swap builtins, `fabs`, operators on `_Atomic` objects, basic `asm` with
  callee-saved clobbers, constructors and destructors with priorities, a
  weak definition, named sections). Built in GNU C11 with `-lm`. Like
  the other programs here it declares what it uses instead of including
  system headers.
- `m5_tls_def.c` and `m5_tls_use.c`: milestone M5 (thread-local variables
  across units and threads, an atomic counter, a structure aligned to 32
  bytes passed by value), linked the four ways with `-pthread`.
- `m8_registers.c`: milestone M8 (register promotion and linear scan at
  `-O1`: a loop variable whose old value is used after the loop, values
  swapped and rotated by edge copies, more live values than registers,
  values live across calls, stack parameters of mixed classes, narrow
  integers in registers, an address-taken local, a `switch` feeding a
  `phi`, and `setjmp`).
