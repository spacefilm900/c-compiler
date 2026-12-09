# M25 profile: spills and register copies at own `-O1` (base M24, `0188cbd`)

Written 2026-12-09 09:43 (Europe/London), before any tuning. Base compiler:
`own-backend` at `0188cbd` (M24 merged), Clang 19.1.7, 8 CPUs. The M24
profile ([BACKEND_PROFILE_M24.md](BACKEND_PROFILE_M24.md)) found stack
loads and stores to be about 21% of the instruction gap to llvm `-O2`;
this profile breaks that part, and register-to-register copies, down by
why each value is in memory.

## Method

- Own `-O1` builds of Lua, SQLite, DOOM, QuickJS, zlib and awk with
  `tools/prof` (`build_prog.py`, `run_cg.py`), callgrind program `Ir`; the
  llvm `-O2` side is the M24 base run (same front end and inputs). Totals
  match M24 (Lua 89.72G, SQLite 4.62G, DOOM 31.79G, QuickJS 6.91G, zlib
  5.81G, awk 2.79G).
- **spill** counts loads and stores at `N(%rbp)`/`N(%rsp)` other than the
  prologue's and epilogues' callee-saved saves; **movrr** counts
  register-to-register moves (the M24 categories).
- A temporary allocator trace (an environment variable in a local build,
  not committed) printed, for every function, each value the allocator
  kept in a frame slot (spill cost, interval, whether it crosses an ABI
  call or a block boundary, how many registers were taken over its range)
  and the role of every other frame slot (callee-saved save, call-save
  slot of a caller-saved home, evict slot, `alloca`, register save area).
  A one-off script joined that with callgrind's per-instruction counts so
  that each executed spill load or store is attributed to a *kind*. The
  analysis scripts are not committed; the kinds below define what they
  count. LLVM's output was used only as a black-box oracle.

## Gap shares


| program | own Ir | llvm-O2 Ir | gap | spill own / O2 | movrr own / O2 |
|---|---|---|---|---|---|
| lua | 89.718G | 57.571G | 32.15G | 3,482M / 1,043M (Δ 7.6% of gap) | 11,710M / 6,913M (Δ 14.9% of gap) |
| sqlite | 4.618G | 2.716G | 1.90G | 690M / 232M (Δ 24.1% of gap) | 560M / 206M (Δ 18.6% of gap) |
| doom | 31.790G | 19.697G | 12.09G | 1,794M / 59M (Δ 14.3% of gap) | 2,706M / 1,823M (Δ 7.3% of gap) |
| qjs | 6.911G | 3.532G | 3.38G | 1,446M / 336M (Δ 32.8% of gap) | 1,024M / 546M (Δ 14.2% of gap) |
| zlib | 5.814G | 3.500G | 2.31G | 562M / 22M (Δ 23.3% of gap) | 814M / 516M (Δ 12.9% of gap) |
| awk | 2.786G | 1.846G | 0.94G | 139M / 83M (Δ 6.0% of gap) | 395M / 200M (Δ 20.8% of gap) |

## What the own spill Ir is (by kind)

| kind (own -O1 spill Ir, M) | lua | sqlite | doom | qjs | zlib | awk |
|---|---|---|---|---|---|---|
| p:crosscall | 1,363 (1.52%) | 366 (7.93%) | 40 (0.13%) | 445 (6.44%) | 2 (0.04%) | 20 (0.72%) |
| p:loop/bound | 591 (0.66%) | 41 (0.88%) | 180 (0.57%) | 55 (0.79%) | 508 (8.74%) | 0 (0.00%) |
| p:local | 0 (0.00%) | 16 (0.35%) | 0 (0.00%) | 0 (0.00%) | 4 (0.06%) | 0 (0.00%) |
| callsave | 842 (0.94%) | 159 (3.43%) | 143 (0.45%) | 178 (2.58%) | 8 (0.13%) | 34 (1.22%) |
| evict | 22 (0.02%) | 0 (0.01%) | 9 (0.03%) | 55 (0.79%) | 40 (0.70%) | 1 (0.03%) |
| alloca | 429 (0.48%) | 84 (1.82%) | 1,384 (4.35%) | 432 (6.25%) | 0 (0.00%) | 45 (1.60%) |
| callee | 160 (0.18%) | 14 (0.30%) | 37 (0.11%) | 13 (0.19%) | 0 (0.00%) | 22 (0.79%) |
| xmmsave | 3 (0.00%) | 0 (0.00%) | 0 (0.00%) | 3 (0.05%) | 0 (0.00%) | 17 (0.61%) |
| phi_in | 0 (0.00%) | 6 (0.12%) | 0 (0.00%) | 0 (0.00%) | 0 (0.00%) | 0 (0.00%) |
| setjmp | 23 (0.03%) | 0 (0.00%) | 0 (0.00%) | 0 (0.00%) | 0 (0.00%) | 1 (0.02%) |
| other | 49 (0.05%) | 5 (0.11%) | 0 (0.00%) | 265 (3.83%) | 0 (0.00%) | 0 (0.00%) |

Kinds: **p:crosscall** value spilled by linear scan, live across an ABI call (pool full; a
caller-saved home "loses" because save/restore around the calls costs more than the slot);
**p:loop/bound** spilled, no call inside, live across a block boundary (so `%rax/%rcx/%rdx` are
not allowed and only 9 homes exist: 5 callee-saved + `%rdi %rsi %r8 %r9`); **callsave** caller-saved
home saved before / restored after each call it crosses; **evict** TEMP home evicted around one
instruction; **alloca** a non-promoted local (struct/array or address taken: memory, not
regalloc); **callee** shrink-wrapped callee-saved saves; **other** aggregates/i128 values.

## Hottest spill sites (function, slot, cause)

| program | function | slot | Ir | cause |
|---|---|---|---|---|
| zlib | longest_match | -104, -120 (+-96, -136, -144) | 216M + 214M (+35M) | 4 loop invariants (`s`, `prev`, `wmask`, `limit`) reloaded in the 17-instruction chain loop; leaf, no calls, maxp=15 vs 9 usable registers |
| DOOM | cmap_to_fb | -92 | 1,384M | `struct color c = colors[*in]` kept in memory (needs SROA, not regalloc) |
| DOOM | R_DrawColumn / R_DrawSpan | -104 / -96 | 104M / 59M | one loop value spilled; maxp = 9 = usable registers + 1 |
| Lua | luaV_execute | -576, -608, -168, -600 | 281M, 271M, 270M, 157M | whole-function values (`L`, `cl`, `k`, ...) crossing calls; all 5 callee-saved taken; maxp=17 |
| Lua | luaV_execute | -48/-56/-64/-72 | 268M+111M+70M+68M | callsave of `%rdi/%rsi/%r8/%r9` homes around calls |
| SQLite | sqlite3VdbeExec | -1224, -1248, -1304, ... | 36M, 31M, 31M | long values crossing calls, maxp=28 |
| SQLite | sqlite3VdbeExec | -48..-72 | 66M | callsave |
| QuickJS | lre_exec_backtrack | -136, -144, -104 | 72M, 72M, 23M | values crossing calls, pool full (maxp=30) |
| QuickJS | JS_CallInternal | many | 511M total | crosscall + callsave + aggregate JSValue temporaries (other 265M) |

Per-function hottest pressure slot, summed (rough upper bound of what **one more callee-saved
register** buys): Lua 0.42%, SQLite 2.0%, DOOM 0.59%, QuickJS 1.9%, zlib 3.9%, awk 0.44% of own Ir.

## Register copies (movrr)

Lua's movrr gap (4.8G) sits mostly in call-heavy code: `index2value` (1.18G, inlined by LLVM),
`lua_geti`/`lua_seti`/`tinsert`/`tremove` (argument and result moves around non-inlined calls)
and `luaV_execute` (+1.1G). By class (own vs O2, Lua): home→leaf 3.43G vs 0.94G,
leaf→home 1.82G vs 0.88G, leaf→temp 1.30G vs 0.11G, temp→home 1.49G vs 0.31G: argument
set-up and result copies, plus two-address copies into the result's home. DOOM's
`DG_DrawFrame` 692M (vs 0) and `cmap_to_fb` are loop copies of the not-promoted struct.
zlib `longest_match` home→leaf 442M: operands copied into a scratch home because the
loop has too few registers. Most movrr is therefore a consequence of (a) calls not inlined
(next milestone) and (b) register pressure (this one).

## Causes, ranked by value for M25

1. **Too few allocatable registers in loops.** Only 9 homes survive a block boundary
   (`%r10/%r11` are dedicated scratches, `%rax/%rcx/%rdx` are evicted around instructions and
   banned at boundaries, `%rbp` is the frame pointer). zlib loses 8.7% of its Ir here, DOOM's
   renderer 0.6%. **Fix: make `%rbp` allocatable** (frame-pointer omission in functions that do
   not need a frame pointer: no dynamic alloca, stacksave, frame chain, realigned byval call,
   inline asm or va_start). +1 callee-saved register everywhere, also for the interpreters.
2. **Values crossing calls in the interpreters** (Lua, SQLite, QuickJS: 1.5-8% of Ir). Same fix
   helps (one more callee-saved); live-range splitting would help the long-lived ones.
3. **Call-save traffic of caller-saved homes** (Lua 0.94%, SQLite 3.4%, QuickJS 2.6%, awk 1.2%):
   each call stores and reloads every live leaf home. **Fix candidate (spill placement):** store
   a value once where it is defined when that is cheaper than storing before each call, and
   only reload after calls.
4. Non-promoted locals (DOOM 4.35% in one function, QuickJS 6.3%, SQLite 1.8%): SROA,
   not register allocation; recommended as a later milestone.
5. Live-range splitting (`split.rs`, disabled since M10 after miscompiles): helps values whose
   pressure is local to part of their range; re-enable only if a measured experiment pays.

## What M25 did with it

See [BACKEND_DESIGN.md](BACKEND_DESIGN.md), "M25 as built", and
[BACKEND_PERF.md](BACKEND_PERF.md), M25. In short: cause 1 by making
`%rbp` allocatable without a frame pointer (plus a `%rcx` hint for
variable shift counts, which the extra register otherwise displaced);
cause 3 by storing a call-crossing caller-saved home once at its
definition when that runs less often than the calls; and a peephole
rotation case that the new homes exposed. Allowing `%rcx`/`%rdx` homes
across block boundaries was measured and dropped (zlib +7.5% `Ir`), as
was counting the cheaper call-save stores in the caller-saved cost model
(QuickJS +0.6%) and a frame-size cap on frame-pointer omission (keeps
`.text` within about 2% but gives up most of the `Ir` gain). zlib's
`longest_match` still reloads its four loop invariants in the chain
loop; the extra register goes to other values of the function (the
allocator's static frequency estimate does not single out the chain
loop's hot path). Causes 2, 4 and 5 remain.
