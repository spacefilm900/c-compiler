# M24 profile: own `-O1` against llvm `-O2` at M23 (`5245170`)

Written 2026-12-08 (Europe/London). Base compiler: `own-backend` at `5245170`
(M23 merged), Clang 19.1.7, 8 CPUs. Run-time gap at M23: `own_big_bench`
geomean own-O1 / llvm-O2 = **1.45×** (M23 session).

## Method

- callgrind via `tools/prof`
  (`build_prog.py` with `PROF_VARIANTS`, `run_cg.py`, `cgmix.py mix/annot`) for
  Lua (harness test scripts), SQLite, DOOM (`freedoom2-demo1`), QuickJS, zlib
  (`deflate-inflate`) and awk (`awk_work.awk` over the M14 60,000-line input).
  Counts are Ir in program code (libc excluded and about equal on both sides).
- Cause attribution classifies every executed instruction once (first
  match wins): **frame** (push/pop/leave/ret/call and prologue/epilogue
  callee-saved saves), **spill** (other loads/stores at `N(%rbp)`/`N(%rsp)`),
  **leafold** (an `lea` whose result is the next instruction's memory base or
  index), **addrimm** (`mov $K` with K an address in the image, mostly GOT
  loads the linker relaxed), **wideimm** (`movabs`/other wide immediates),
  **jmp** (unconditional direct), **testafter** (`test %r,%r` right after an
  ALU op that set the flags already), **movrr**, other **lea**, **rest**.
- The hot functions' machine code was compared side by side (LLVM's output is used only as a black-box oracle).
- The classification and comparison scripts were one-off analysis tools
  and are not committed; the categories above define what they count.

## Program-code Ir at M23

| program | own-O1 | llvm-O2 | own/O2 | gap |
|---|---:|---:|---:|---:|
| Lua | 93.76G | 57.57G | 1.63 | 36.19G |
| SQLite | 4.62G | 2.72G | 1.70 | 1.90G |
| DOOM | 33.76G | 19.70G | 1.71 | 14.07G |
| QuickJS | 7.03G | 3.53G | 1.99 | 3.49G |
| zlib | 5.81G | 3.50G | 1.66 | 2.31G |
| awk | 2.78G | 1.85G | 1.51 | 0.94G |

## Gap by instruction cause (share of each program's Ir gap)

| cause | Lua | SQLite | DOOM | QuickJS | zlib | awk | mean |
|---|---:|---:|---:|---:|---:|---:|---:|
| spill (stack loads/stores) | 24.7% | 24.3% | 10.4% | 34.9% | 23.2% | 5.9% | **20.6%** |
| frame (calls, saves, push/pop) | 25.8% | 22.3% | 1.2% | 13.7% | 0.2% | 24.1% | **14.6%** |
| movrr | 7.2% | 18.5% | 6.3% | 13.6% | 12.9% | 20.7% | **13.2%** |
| leafold (unfolded lea→mem) | 11.8% | 10.7% | 6.0% | 11.1% | 16.4% | 7.1% | **10.5%** |
| other lea | 11.0% | 6.0% | 8.6% | 4.8% | 2.1% | 1.6% | 5.7% |
| jmp | 5.0% | 4.3% | 12.2% | 5.9% | 1.0% | 1.3% | 5.0% |
| addrimm (GOT in loops) | 0.0% | 0.0% | 16.2% | 0.0% | 0.1% | 1.5% | 3.0% |
| testafter | 3.7% | 1.9% | 0.0% | 0.6% | 0.1% | 6.8% | 2.2% |
| wideimm | -0.1% | 0.2% | 4.9% | 0.3% | -0.1% | 0.1% | 0.9% |
| rest (ALU, loads, jcc, SSE…) | 11.0% | 11.9% | 34.1% | 15.1% | 44.0% | 30.9% | 24.5% |

"rest" is mostly *extra* real loads and ALU work: loop-invariant loads not
hoisted, values reloaded through pointers each iteration, compares not merged.

## Hot functions (share of each program's gap)

- **Lua**: `luaV_execute` 37.1%, `index2value` 26.4% (not inlined at own; LLVM
  inlines it into `lua_geti`/`lua_seti`, which add 7.5% and 9.6%),
  `luaD_precall` 1.4%.
- **SQLite**: `sqlite3VdbeExec` 21.5%, `sqlite3BtreeTableMoveto` 9.2%,
  `vdbeRecordCompareInt` 6.3%, `sqlite3BtreeIndexMoveto` 4.6%.
- **DOOM**: `cmap_to_fb` 46.7%, `DG_DrawFrame` (harness frame hash) 41.3%,
  renderer (`R_DrawColumn`, `R_DrawSpan`, `R_RenderSegLoop`) ~8.6%.
- **QuickJS**: `lre_exec_backtrack` 50.7% (inlined into `lre_exec` by LLVM),
  `JS_CallInternal` 28.1%, `js_call_c_function` 3.1%.
- **zlib**: `longest_match` 74.1%, `slide_hash` 10.5% (LLVM vectorises it),
  `deflate_slow` 6.5%.
- **awk**: `entry_cmp` 13.4%, `execute` 12.1%, `setfval` 8.0%, `getfval` 5.6%.

## Gap by root cause (mechanism), with evidence and cost

Estimated shares are of the six programs' total gap in the units noted; the
causes overlap with the instruction table above (a spilled interpreter `pc`
shows up as "spill").

| # | root cause | estimated share | evidence | cost to fix |
|---|---|---|---|---|
| 1 | **Computed-goto state forced to memory.** mem2reg and regalloc keep any value that needs a phi at an `indirectbr` destination in memory; hcc's front end emits one `indirectbr` per `goto *` site. | Lua ~19% of its gap (~7G Ir in `luaV_execute`: `pc`, `base`, `i`, `trap` in `-0xb0/-0xa8/-0xb8/-0xb4(%rbp)`); QuickJS `JS_CallInternal` (207 sites) a few % | each Lua opcode handler loads/stores `pc` and `base` through the frame; LLVM keeps them in callee-saved registers | **Low–medium.** Funnel sites with one label list into a shared dispatch block (one phi per value), promote only widely used variables there, then tail-duplicate the `jmp *` in the peephole (Ertl & Gregg, JILP 2003). **Done in M24a.** |
| 2 | **Register pressure / spills in big loops** (no live-range splitting: `split.rs` is disabled; `%rbp` is reserved as frame pointer). | spill 20.6% mean; SQLite VdbeExec, QuickJS, zlib `longest_match` invariants spilled | `longest_match` reloads `s->window`, `limit`, `chain_length` from the frame every iteration | **High.** Re-enable splitting around calls/loops; allocate `%rbp` (needs FPO). Several % of Ir on SQLite/QuickJS/zlib. |
| 3 | **Calls and frames on hot paths**: leaf helpers not inlined (`index2value`, `lre_exec_backtrack`), full prologue on paths that do not need it (no shrink-wrapping). | frame 14.6% mean; Lua `index2value` alone 26% of Lua's gap (call+frame+arg moves) | LLVM inlines both; own's inliner rejects them on size | **Medium.** Raise the inline budget for hot leaf callees with a single hot caller; shrink-wrap callee-saved saves. Strict leaf FPO alone is worth <0.2% (awk 2.7% via `entry_cmp`): not worth it alone. |
| 4 | **GOT address reloads in loops.** Non-local globals are loaded from the GOT at every use; linker relaxes to `mov $sym`. | DOOM addrimm 16.2% of its gap | `cmap_to_fb` and `DG_DrawFrame` inner loops reload `colormaps`, `screen` addresses | **Low.** Hoist the address to the loop preheader. **Done in M24b.** |
| 5 | **Unfolded address arithmetic** (lea then load). Subkinds: A local symbol + index (`rip` cannot take an index), B base just reloaded from the stack, C frame address `lea N(%rbp)` (47% of QuickJS's), D lea dest overwritten by its use, E multi-use/cross-block (largest in Lua/SQLite/awk). | leafold 10.5% mean (2.5–6.6% of own Ir) | QuickJS JSValue returns: `leaq N(%rbp),%rcx; movq %rax,(%rcx)` | **Medium.** A/B/C are ~1–3.5% of Ir and local to isel; E needs addressing-mode selection across uses. |
| 6 | **Loop-invariant loads and store→load through memory** (no load LICM with alias info; no store forwarding of `L->top`). | big part of "rest" (24.5% mean); DOOM, zlib | DOOM struct copy through the stack; Lua stores then reloads `L->top` | **Medium–high** (needs type-based or field alias rules). |
| 7 | **Block layout / jumps**: inner loops not rotated when the header has several exits; jumps to jumps. | jmp 5.0% mean, DOOM 12.2% | DOOM inner loop ends in `jmp` back to the test | **Low–medium.** |
| 8 | **Aggregate returns through memory** (QuickJS `JSValue` 16-byte struct returned in rax:rdx but stored to a frame temporary). | QuickJS a few % | see 5C | **Medium.** |
| 9 | **Redundant `test` after flag-setting ALU op** | testafter 2.2% mean, awk 6.8%, Lua 3.7% | `subl …; testl %eax,%eax; jne` | **Low** peephole; small wall gain. |
| 10 | Wide immediates in loops (`movabs`) | DOOM 4.9% | hash constant in `DG_DrawFrame` loop | **Low** (hoist like 4). |
| — | Missing vectorisation (`slide_hash`) and induction-variable strength reduction | zlib 10.5% (vector); IV SR a few % in DOOM/zlib | | High; out of scope for now. |

Tried and rejected: irreducible-loop depth for spill costs (SCC depth in
`cost.rs`): no effect, as `luaV_execute`'s loops are already natural (depth ≤4).

## Choice for M24

The profile picks **(1) computed-goto dispatch** (largest single cause on the
largest program, cheap, also helps QuickJS) and **(4) GOT address hoisting**
(DOOM's single biggest cheap cause). Results are in the next section and in
`NOTES.md`; benchmarks against M23 are in `docs/BACKEND_PERF.md`.

## Results of M24 (callgrind program Ir, own `-O1`)

| program | M23 | M24a only (dispatch) | M24 final (a+b) | change |
|---|---:|---:|---:|---:|
| Lua (9 workloads) | 93.758G | 89.797G | 89.726G | −4.3% |
| SQLite | 4.620G | – | 4.618G | −0.0% |
| DOOM (timedemo) | 33.763G | – | 31.790G | −5.8% |
| QuickJS | 7.026G | 6.911G | 6.911G | −1.6% |
| zlib | 5.809G | – | 5.814G | +0.1% |
| awk | 2.784G | – | 2.786G | +0.1% |

In Lua `luaV_execute` fell from 36.64G to 32.61G (−11%) with five values
carried through the dispatch block (address, `pc`, `base`, `i`, `trap`);
in QuickJS `JS_CallInternal` fell by 6%. In DOOM `cmap_to_fb` fell by
5.3% and `DG_DrawFrame` by 8.3%. Wall time and `own_big_bench` are in
`docs/BACKEND_PERF.md` (M24).

Symbol hoisting variants: hoisting in every loop cost awk +1.7% Ir
(`execute`: five addresses with one use each across five calls);
skipping every loop with a call lost most of DOOM's gain (`cmap_to_fb`'s
loop has a cold `I_Error` call). The kept rule moves an address in a
loop that calls only if its frequency-weighted uses exceed the
frequency-weighted calls.

## Recommended next milestones (expected gains)

1. **Register pressure**: re-enable live-range splitting (`split.rs`) and make
   `%rbp` allocatable with frame-pointer omission in functions without
   dynamic allocas: spill 20% of gap → expect 3–8% Ir on SQLite, QuickJS, zlib.
2. **Hot-leaf inlining and shrink-wrapping**: inline `index2value`-like leaves
   with hot call sites, inline single-caller `lre_exec_backtrack`; move
   callee-saved saves off fast paths: Lua 5–10%, QuickJS 10%+.
3. **Address-mode folding** (leafold A/B/C, then E): 2–4% Ir across programs.
4. **Load LICM / store forwarding** with simple alias rules: DOOM, zlib 5–10%.
5. **Aggregate returns in registers** (JSValue): QuickJS 2–4%.
6. **Block layout + test-after-ALU peephole**: 1–3%.
