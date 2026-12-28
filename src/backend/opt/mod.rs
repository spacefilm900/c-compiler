//! The own back end's optimisations on BIR (docs/BACKEND_DESIGN.md,
//! section 11).
//!
//! Each optimisation is its own pass in its own file and can be switched
//! off on its own ([`Passes`]). At `-O0` none runs; at `-O1` and above
//! every pass implemented so far runs, in this order:
//!
//! 1. [`mem2reg`]: local variables kept in SSA values instead of stack
//!    memory (register promotion), in every function;
//! 2. [`inline`], once for the whole module: small leaf functions copied
//!    into their callers (Ayers, Gottlieb and Schooler, PLDI 1997);
//! 3. then, on each function, up to four rounds of:
//!    - [`constfold`]: operations on constants computed at compile time,
//!      and branches on constants turned into jumps;
//!    - [`simplify`]: identities such as `x + 0`, division and remainder
//!      by a power of two as shifts and masks, and sign extensions of
//!      values known to be non-negative as zero extensions (M23);
//!    - [`branch`]: branches on booleans computed from a compare (`!`,
//!      `&&`, `||`) turned into branches on the compare, with jump
//!      threading through phis of constant booleans (M20);
//!    - [`gvn`]: common-subexpression elimination and global value
//!      numbering of pure integer and pointer operations (Alpern, Wegman
//!      and Zadeck, POPL 1988; Click, PLDI 1995);
//!    - [`licm`]: loop-invariant computations moved to the preheader
//!      (Click, PLDI 1995);
//!    - [`dce`]: unused side-effect-free instructions and unreachable
//!      blocks deleted;
//! 4. `regalloc`: not a BIR pass, but a switch for code generation, which
//!    then keeps values in registers chosen by linear scan
//!    ([`super::regalloc`]) instead of a stack slot each;
//! 5. `align`: not a BIR pass either, but a switch for assembling: when
//!    hcc assembles its own output (`-c`, `--link`), the assembler pads
//!    so that no jump crosses or ends on a 32-byte boundary (M29);
//! 6. `layout`: not a BIR pass: blocks are emitted in an order chosen from
//!    estimated branch frequencies (M30, [`super::blockorder`]).
//!
//! The verifier checks every function again after each pass, so a pass
//! that breaks the SSA rules is an ordinary error naming the pass, not a
//! miscompile.

pub mod addrsink;
pub mod branch;
pub mod cmov;
pub mod constfold;
pub mod dce;
pub mod dispatch;
pub mod dse;
mod got_addr;
pub mod gvn;
pub mod inline;
pub mod ivsr;
pub mod jump_thread;
pub mod known_bits;
pub mod licm;
pub mod loadelim;
pub mod loop_idiom;
mod loop_idiom_o2;
pub mod loop_unroll;
pub mod mem2reg;
pub mod scalar_prom;
pub mod simplify;
pub mod sra;

use std::collections::{HashMap, HashSet};

use super::bir::*;
use super::phase::{self, Column};
use super::verify::verify_function;

/// Which passes run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Passes {
    /// Multi-use same-block `PtrOff` chain folding (M54, `-O2`).
    pub addr_chain_o2: bool,
    /// Addressing-mode chain folding, power-of-two shift-add, RMW memory
    /// instructions and extended load-compare fusion (M48, `-O2`).
    pub addr_fold_o2: bool,
    /// Enhanced `-O2` pointer provenance and LICM load cap (M50, `-O2`).
    pub alias_o2: bool,
    /// Code alignment (M29): not a BIR pass; when hcc assembles, the
    /// assembler keeps branches from crossing or ending on a 32-byte
    /// boundary ([`crate::link_own`]).
    pub align: bool,
    /// `-O2` branch-alignment policy (M52): suppresses the M29 assembler
    /// 32-byte branch-boundary padding at `-O2` only ([`crate::link_own`]).
    pub align_o2: bool,
    /// Loop-invariant table-base and global-load hoisting + remat priority
    /// (M53, `-O2`).
    pub base_hoist_o2: bool,
    /// Pin hoisted loop-invariant rematerialised addresses in unused
    /// callee-saved registers (M56, `-O2`).
    pub hoist_addr_pin_o2: bool,
    pub branch: bool,
    /// Fold commutative `OP s, d; movq d, s` into `OP d, s` when `d` is dead (M55, `-O2`).
    pub commute_copy_o2: bool,
    pub constfold: bool,
    pub dce: bool,
    pub dispatch: bool,
    /// Dead-store elimination (M50, `-O2`, [`dse`]).
    pub dse: bool,
    /// Nested/conditional fill & copy idiom + SSE2 wide fills (M52, `-O2`, [`loop_idiom`]).
    pub fill_nest_o2: bool,
    pub gvn: bool,
    /// Extended `-O2` GVN: canonical compares, reassociation, congruent phis (M51, `-O2`).
    pub gvn_o2: bool,
    /// Small-leaf external-linkage loop inlining and scaled per-caller
    /// small-leaf budget (M53, `-O2`, [`inline`]).
    pub inline_leaf_o2: bool,
    /// Broader `-O2` inlining heuristics (M48, [`inline`]).
    pub inline_o2: bool,
    pub inlining: bool,
    /// Induction-variable strength reduction (M46, [`ivsr`]).
    pub ivsr: bool,
    /// Bounded `-O2` jump threading across correlated branches (M51, `-O2`).
    pub jump_thread_o2: bool,
    /// Known-bits and value-range analysis + `-O2` test/mask cleanups (M51, `-O2`).
    pub known_bits_o2: bool,
    /// Block order by estimated branch frequency (M30): not a BIR pass;
    /// instruction selection emits the blocks in the order
    /// [`super::blockorder`] chooses, and only when `regalloc` is on too
    /// (`--own-passes=regalloc,layout` is the smallest explicit list).
    pub layout: bool,
    /// Allow peephole `lea`-fold liveness to look through block labels and
    /// treat non-return caller-saved registers as dead at `ret` (M55, `-O2`).
    pub lea_fold_labels_o2: bool,
    /// Multi-use `leaq` folding across labels and conditional jumps (M56, `-O2`).
    pub lea_fold_multi_o2: bool,
    /// Reserve `leaf_saved` slots only for caller-saved registers actually
    /// needed and omit unused leaf frames (M53, `-O2`).
    pub leaf_frame_o2: bool,
    pub licm: bool,
    /// Redundant load elimination (M39, [`loadelim`]).
    pub loadelim: bool,
    /// Loop-idiom recognition: memset, wide constant fills, memcpy/memmove (M50, `-O2`, [`loop_idiom`]).
    pub loop_idiom: bool,
    /// Loop unrolling: full and 4x partial (M50, `-O2`, [`loop_unroll`]).
    pub loop_unroll: bool,
    /// Single-use non-volatile load folding into `BinOp`/`PtrIndex` and
    /// `and $0xff/$0xffff` to `movzbl`/`movzwl` (M54, `-O2`).
    pub mem_alu_o2: bool,
    pub mem2reg: bool,
    pub regalloc: bool,
    /// General `-O2` register allocator (M49, [`super::regalloc::o2`]).
    pub regalloc_o2: bool,
    /// Sink `movq %rX, %rax` into the defining chain of `%rX` (M55, `-O2`).
    pub ret_copy_sink_o2: bool,
    /// Honour explicit `TEMP` physical hints for short single-block live
    /// ranges with no clobber (M54, `-O2`).
    pub short_temp_hint_o2: bool,
    pub simplify: bool,
    /// Scalar replacement of small aggregates (M39, [`sra`]), before
    /// register promotion.
    pub sra: bool,
    /// Extended `-O2` multi-field SROA for by-value chunks and aggregates (M51, `-O2`).
    pub sroa_o2: bool,
    /// Sibling tail-call optimisation (M48, `-O2`).
    pub tailcall: bool,
    /// Unrolled `PtrIndex` displacement folding and direct IV step (M54, `-O2`).
    pub unroll_iv_o2: bool,
    /// Extended `-O2` inlining: single-site internal callees and small
    /// non-leaf fast-path helpers (M57, `-O2`).
    pub inline_o2_ext: bool,
    /// Loop-carried scalar register promotion with must-store soundness (M57, `-O2`).
    pub scalar_prom_o2: bool,
    /// Hoisted-pattern 64-byte SSE2 `memfill64` assembly loop (M57, `-O2`).
    pub memfill64_loop_o2: bool,
    /// Separate read/write liveness sub-slots in `-O2` register allocation and coalescing (M58, `-O2`).
    pub use_def_slots_o2: bool,
    /// Frequency-guarded speculative LICM for expensive trap-free loop-invariant ops (M58, `-O2`).
    pub spec_licm_o2: bool,
    /// Repeating constant-pattern array fills via wide SSE2 stores (M59, `-O2`).
    pub periodic_fill_o2: bool,
    /// If-conversion of simple pure diamonds/triangles to `select`/`cmov` and multi-step boolean simplification (M59, `-O2`).
    pub cmov_o2: bool,
    /// Direct `%rip`-relative addressing for non-weak, non-TLS external data globals (M59, `-O2`).
    /// Applied only together with [`Passes::rip_global_executable`], because a
    /// separately compiled object must stay linkable into a shared library.
    pub rip_global_o2: bool,
    /// Set by the driver when `--backend=own --link` builds an executable
    /// (not a shared library). Only then may `rip_global_o2` address external
    /// data directly. `-c` and `-S` leave this false.
    pub rip_global_executable: bool,
    /// M60 (`-O2`): hoist and reuse GOT-loaded addresses of external/preemptible
    /// globals across loops and dominated uses while keeping `-shared` compatibility.
    pub got_addr_o2: bool,
}

impl Passes {
    /// No pass: the spill-everything baseline (`-O0`).
    pub const NONE: Passes = Passes {
        addr_chain_o2: false,
        addr_fold_o2: false,
        alias_o2: false,
        align: false,
        align_o2: false,
        base_hoist_o2: false,
        hoist_addr_pin_o2: false,
        branch: false,
        commute_copy_o2: false,
        constfold: false,
        dce: false,
        dispatch: false,
        dse: false,
        fill_nest_o2: false,
        gvn: false,
        gvn_o2: false,
        inline_leaf_o2: false,
        inline_o2: false,
        inlining: false,
        ivsr: false,
        jump_thread_o2: false,
        known_bits_o2: false,
        layout: false,
        lea_fold_labels_o2: false,
        lea_fold_multi_o2: false,
        leaf_frame_o2: false,
        licm: false,
        loadelim: false,
        loop_idiom: false,
        loop_unroll: false,
        mem_alu_o2: false,
        mem2reg: false,
        regalloc: false,
        regalloc_o2: false,
        ret_copy_sink_o2: false,
        short_temp_hint_o2: false,
        simplify: false,
        sra: false,
        sroa_o2: false,
        tailcall: false,
        unroll_iv_o2: false,
        inline_o2_ext: false,
        scalar_prom_o2: false,
        memfill64_loop_o2: false,
        use_def_slots_o2: false,
        spec_licm_o2: false,
        periodic_fill_o2: false,
        cmov_o2: false,
        rip_global_o2: false,
        rip_global_executable: false,
        got_addr_o2: false,
    };
    /// Frozen `-O1` pass set (byte-identical to M47).
    pub const O1: Passes = Passes {
        addr_chain_o2: false,
        addr_fold_o2: false,
        alias_o2: false,
        align: true,
        align_o2: false,
        base_hoist_o2: false,
        hoist_addr_pin_o2: false,
        branch: true,
        commute_copy_o2: false,
        constfold: true,
        dce: true,
        dispatch: true,
        dse: false,
        fill_nest_o2: false,
        gvn: true,
        gvn_o2: false,
        inline_leaf_o2: false,
        inline_o2: false,
        inlining: true,
        ivsr: true,
        jump_thread_o2: false,
        known_bits_o2: false,
        layout: true,
        lea_fold_labels_o2: false,
        lea_fold_multi_o2: false,
        leaf_frame_o2: false,
        licm: true,
        loadelim: true,
        loop_idiom: false,
        loop_unroll: false,
        mem_alu_o2: false,
        mem2reg: true,
        regalloc: true,
        regalloc_o2: false,
        ret_copy_sink_o2: false,
        short_temp_hint_o2: false,
        simplify: true,
        sra: true,
        sroa_o2: false,
        tailcall: false,
        unroll_iv_o2: false,
        inline_o2_ext: false,
        scalar_prom_o2: false,
        memfill64_loop_o2: false,
        use_def_slots_o2: false,
        spec_licm_o2: false,
        periodic_fill_o2: false,
        cmov_o2: false,
        rip_global_o2: false,
        rip_global_executable: false,
        got_addr_o2: false,
    };
    /// `-O2` pass set: `-O1` plus M48+ aggressive passes.
    pub const O2: Passes = Passes {
        addr_chain_o2: true,
        addr_fold_o2: true,
        alias_o2: true,
        align_o2: true,
        base_hoist_o2: true,
        hoist_addr_pin_o2: true,
        commute_copy_o2: true,
        dse: true,
        fill_nest_o2: true,
        gvn_o2: true,
        inline_leaf_o2: true,
        inline_o2: true,
        inline_o2_ext: true,
        jump_thread_o2: false,
        known_bits_o2: true,
        lea_fold_labels_o2: true,
        lea_fold_multi_o2: true,
        leaf_frame_o2: true,
        loop_idiom: true,
        loop_unroll: true,
        mem_alu_o2: true,
        memfill64_loop_o2: true,
        regalloc_o2: true,
        ret_copy_sink_o2: true,
        scalar_prom_o2: true,
        short_temp_hint_o2: true,
        spec_licm_o2: true,
        periodic_fill_o2: true,
        cmov_o2: true,
        rip_global_o2: true,
        rip_global_executable: false,
        got_addr_o2: true,
        sroa_o2: true,
        use_def_slots_o2: true,
        tailcall: true,
        unroll_iv_o2: true,
        ..Passes::O1
    };
    /// Every pass implemented so far (`-O2`).
    pub const ALL: Passes = Passes::O2;

    /// The passes for an optimisation level (`-O0` is 0, `-O1` is 1,
    /// `-O2` and above are 2).
    pub fn for_level(level: u8) -> Passes {
        match level {
            0 => Passes::NONE,
            1 => Passes::O1,
            _ => Passes::O2,
        }
    }

    /// Parse `--own-passes=LIST`: `none`, `o1`, `o2`, `all`, or a
    /// comma-separated list of pass names.
    pub fn parse(list: &str) -> Result<Passes, String> {
        match list {
            "none" => return Ok(Passes::NONE),
            "o1" => return Ok(Passes::O1),
            "o2" => return Ok(Passes::O2),
            "all" => return Ok(Passes::ALL),
            _ => {}
        }
        let mut passes = Passes::NONE;
        for name in list.split(',') {
            match name {
                "none" | "o1" | "o2" | "all" => {
                    return Err(format!(
                        "'{name}' stands alone in --own-passes; it cannot be part of a list"
                    ))
                }
                "addr_chain_o2" => passes.addr_chain_o2 = true,
                "addr_fold_o2" => passes.addr_fold_o2 = true,
                "alias_o2" => passes.alias_o2 = true,
                "align" => passes.align = true,
                "align_o2" => passes.align_o2 = true,
                "base_hoist_o2" => passes.base_hoist_o2 = true,
                "hoist_addr_pin_o2" => passes.hoist_addr_pin_o2 = true,
                "branch" => passes.branch = true,
                "commute_copy_o2" => passes.commute_copy_o2 = true,
                "constfold" => passes.constfold = true,
                "dce" => passes.dce = true,
                "dispatch" => passes.dispatch = true,
                "dse" => passes.dse = true,
                "fill_nest_o2" => passes.fill_nest_o2 = true,
                "gvn" => passes.gvn = true,
                "gvn_o2" => passes.gvn_o2 = true,
                "inline" => passes.inlining = true,
                "inline_leaf_o2" => passes.inline_leaf_o2 = true,
                "inline_o2" => passes.inline_o2 = true,
                "ivsr" => passes.ivsr = true,
                "jump_thread_o2" => passes.jump_thread_o2 = true,
                "known_bits_o2" => passes.known_bits_o2 = true,
                "layout" => passes.layout = true,
                "lea_fold_labels_o2" => passes.lea_fold_labels_o2 = true,
                "lea_fold_multi_o2" => passes.lea_fold_multi_o2 = true,
                "leaf_frame_o2" => passes.leaf_frame_o2 = true,
                "licm" => passes.licm = true,
                "loadelim" => passes.loadelim = true,
                "loop_idiom" => passes.loop_idiom = true,
                "loop_unroll" => passes.loop_unroll = true,
                "mem_alu_o2" => passes.mem_alu_o2 = true,
                "mem2reg" => passes.mem2reg = true,
                "regalloc" => passes.regalloc = true,
                "regalloc_o2" => passes.regalloc_o2 = true,
                "ret_copy_sink_o2" => passes.ret_copy_sink_o2 = true,
                "short_temp_hint_o2" => passes.short_temp_hint_o2 = true,
                "simplify" => passes.simplify = true,
                "sra" => passes.sra = true,
                "sroa_o2" => passes.sroa_o2 = true,
                "tailcall" => passes.tailcall = true,
                "unroll_iv_o2" => passes.unroll_iv_o2 = true,
                "inline_o2_ext" => passes.inline_o2_ext = true,
                "scalar_prom_o2" => passes.scalar_prom_o2 = true,
                "memfill64_loop_o2" => passes.memfill64_loop_o2 = true,
                "use_def_slots_o2" => passes.use_def_slots_o2 = true,
                "spec_licm_o2" => passes.spec_licm_o2 = true,
                "periodic_fill_o2" => passes.periodic_fill_o2 = true,
                "cmov_o2" => passes.cmov_o2 = true,
                "rip_global_o2" => passes.rip_global_o2 = true,
                "got_addr_o2" => passes.got_addr_o2 = true,
                _ => {
                    return Err(format!(
                        "unknown own back end pass '{name}'; use dispatch, sra, sroa_o2, mem2reg, constfold, simplify, known_bits_o2, branch, jump_thread_o2, dce, gvn, gvn_o2, loadelim, dse, licm, alias_o2, base_hoist_o2, spec_licm_o2, hoist_addr_pin_o2, ivsr, loop_idiom, fill_nest_o2, loop_unroll, unroll_iv_o2, inline, inline_o2, inline_leaf_o2, inline_o2_ext, scalar_prom_o2, memfill64_loop_o2, periodic_fill_o2, cmov_o2, rip_global_o2, got_addr_o2, tailcall, addr_fold_o2, addr_chain_o2, mem_alu_o2, regalloc, regalloc_o2, short_temp_hint_o2, use_def_slots_o2, leaf_frame_o2, lea_fold_labels_o2, lea_fold_multi_o2, ret_copy_sink_o2, commute_copy_o2, align, align_o2, layout, o1, o2, all or none (layout also needs regalloc: use regalloc,layout)"
                    ))
                }
            }
        }
        Ok(passes)
    }
}

/// Run the selected passes on every function of `module`.
pub fn run(module: &mut Module, passes: Passes) -> Result<(), String> {
    // `rip_global_executable` describes the link, not an optimisation, so it
    // does not take a `-O0` compilation out of the no-pass path.
    if (Passes {
        rip_global_executable: false,
        ..passes
    }) == Passes::NONE
    {
        if phase::time("opt/alwaysinline", || inline::run_always_inline(module)) {
            for func in &module.funcs {
                if !func.is_declaration() {
                    check(func, "always-inlining")?;
                }
            }
        }
        return Ok(());
    }
    // Dead-code removal deletes blocks and branch threading bypasses
    // them, so those two need the labels.
    let taken = if passes.dce || passes.branch || passes.jump_thread_o2 {
        phase::time("opt/address-taken", || address_taken_blocks(module))
    } else {
        HashMap::new()
    };
    let none = HashSet::new();
    for func in &mut module.funcs {
        if func.is_declaration() {
            continue;
        }
        let fname = func.name.clone();
        if passes.dispatch
            && phase::time_func("opt/dispatch", &fname, Column::Opt, || dispatch::run(func))
        {
            check(func, "computed-goto dispatch")?;
        }
        if (passes.sra || passes.sroa_o2)
            && phase::time_func("opt/sra", &fname, Column::Opt, || {
                if passes.sroa_o2 {
                    sra::run_o2(func)
                } else {
                    sra::run(func)
                }
            })
        {
            check(func, "scalar replacement")?;
        }
        if passes.mem2reg
            && phase::time_func("opt/mem2reg", &fname, Column::Opt, || mem2reg::run(func))
        {
            check(func, "register promotion")?;
        }
    }
    if (passes.inlining || passes.inline_o2 || passes.inline_leaf_o2 || passes.inline_o2_ext)
        && phase::time("opt/inline", || {
            if passes.inline_o2 || passes.inline_leaf_o2 || passes.inline_o2_ext {
                inline::run_o2_ext(module, passes.inline_leaf_o2, passes.inline_o2_ext)
            } else {
                inline::run(module)
            }
        })
    {
        for func in &mut module.funcs {
            if func.is_declaration() {
                continue;
            }
            check(func, "inlining")?;
            let fname = func.name.clone();
            if (passes.sra || passes.sroa_o2)
                && phase::time_func("opt/sra", &fname, Column::Opt, || {
                    if passes.sroa_o2 {
                        sra::run_o2(func)
                    } else {
                        sra::run(func)
                    }
                })
            {
                check(func, "post-inline scalar replacement")?;
            }
            if passes.mem2reg
                && phase::time_func("opt/mem2reg", &fname, Column::Opt, || mem2reg::run(func))
            {
                check(func, "post-inline register promotion")?;
            }
        }
    }
    let local = super::emit::local_symbols_with(
        module,
        passes.rip_global_o2 && passes.rip_global_executable,
    );
    let tls = super::emit::thread_local_symbols(module);
    // M59: external data globals that `rip_global_o2` addresses directly.
    // Their addresses are still hoisted out of loops (see
    // `licm::hoist_symbols_with_rip`).
    let rip_direct: HashSet<String> = if passes.rip_global_o2 && passes.rip_global_executable {
        let before = super::emit::local_symbols_with(module, false);
        local.difference(&before).cloned().collect()
    } else {
        HashSet::new()
    };
    let globals = if passes.loadelim
        || passes.licm
        || passes.dse
        || passes.scalar_prom_o2
        || passes.loop_idiom
        || passes.fill_nest_o2
        || passes.memfill64_loop_o2
        || passes.periodic_fill_o2
    {
        if passes.alias_o2 || passes.scalar_prom_o2 {
            loadelim::globals_o2(module)
        } else {
            loadelim::globals(module)
        }
    } else {
        loadelim::Globals::default()
    };
    let mut any_loop_idiom = false;
    for func in &mut module.funcs {
        if func.is_declaration() {
            continue;
        }
        let fname = func.name.clone();
        let keep = taken.get(&func.name).unwrap_or(&none);
        // Removing blocks can leave a phi with one incoming value, which
        // folding then replaces; a few rounds reach a fixed point in
        // practice, and the bound keeps a pathological function cheap.
        for _ in 0..4 {
            let mut changed = false;
            if passes.constfold {
                changed |= phase::time_func("opt/constfold", &fname, Column::Opt, || {
                    constfold::run(func)
                });
                check(func, "constant folding")?;
            }
            if passes.simplify
                && phase::time_func("opt/simplify", &fname, Column::Opt, || simplify::run(func))
            {
                check(func, "algebraic simplification")?;
                changed = true;
            }
            if passes.known_bits_o2
                && phase::time_func("opt/known_bits", &fname, Column::Opt, || {
                    known_bits::run(func)
                })
            {
                check(func, "known-bits simplification")?;
                changed = true;
            }
            if passes.branch
                && phase::time_func("opt/branch", &fname, Column::Opt, || {
                    branch::run(func, keep)
                })
            {
                // Checked only when it changed something.
                check(func, "branch simplification")?;
                changed = true;
            }
            if passes.cmov_o2
                && phase::time_func("opt/cmov_simplify", &fname, Column::Opt, || {
                    cmov::simplify(func)
                })
            {
                check(func, "cmov boolean simplification")?;
                changed = true;
            }
            if passes.jump_thread_o2
                && phase::time_func("opt/jump_thread", &fname, Column::Opt, || {
                    jump_thread::run(func, keep)
                })
            {
                check(func, "jump threading")?;
                changed = true;
            }
            if passes.gvn || passes.gvn_o2 {
                changed |= phase::time_func("opt/gvn", &fname, Column::Opt, || {
                    if passes.gvn_o2 {
                        gvn::run_o2(func)
                    } else {
                        gvn::run(func)
                    }
                });
                check(func, "value numbering")?;
            }
            if passes.loadelim
                && phase::time_func("opt/loadelim", &fname, Column::Opt, || {
                    loadelim::run(func, &globals)
                })
            {
                // Checked only when it changed something.
                check(func, "load elimination")?;
                changed = true;
            }
            if passes.dse
                && phase::time_func("opt/dse", &fname, Column::Opt, || dse::run(func, &globals))
            {
                check(func, "dead-store elimination")?;
                changed = true;
            }
            if passes.licm {
                changed |= phase::time_func("opt/licm", &fname, Column::Opt, || {
                    if passes.alias_o2 || passes.base_hoist_o2 || passes.spec_licm_o2 {
                        licm::run_o2_spec(
                            func,
                            &globals,
                            passes.alias_o2,
                            passes.base_hoist_o2,
                            passes.spec_licm_o2,
                        )
                    } else {
                        licm::run(func, &globals)
                    }
                });
                check(func, "loop-invariant motion")?;
            }
            if passes.scalar_prom_o2
                && phase::time_func("opt/scalar_prom", &fname, Column::Opt, || {
                    scalar_prom::run(func, &globals)
                })
            {
                check(func, "scalar promotion")?;
                changed = true;
            }
            if passes.ivsr && phase::time_func("opt/ivsr", &fname, Column::Opt, || ivsr::run(func))
            {
                check(func, "induction-variable strength reduction")?;
                changed = true;
            }
            if passes.dce {
                changed |=
                    phase::time_func("opt/dce", &fname, Column::Opt, || dce::run(func, keep));
                check(func, "dead-code removal")?;
            }
            if !(changed
                && (passes.constfold
                    || passes.simplify
                    || passes.branch
                    || passes.gvn
                    || passes.loadelim
                    || passes.licm)
                && passes.dce)
            {
                break;
            }
        }
        let mut loop_changed = false;
        if (passes.loop_idiom
            || passes.fill_nest_o2
            || passes.memfill64_loop_o2
            || passes.periodic_fill_o2)
            && phase::time_func("opt/loop_idiom", &fname, Column::Opt, || {
                loop_idiom::run_with_m59(
                    func,
                    &globals,
                    passes.fill_nest_o2,
                    passes.memfill64_loop_o2,
                    passes.periodic_fill_o2,
                )
            })
        {
            check(func, "loop-idiom recognition")?;
            loop_changed = true;
            any_loop_idiom = true;
        }
        if passes.loop_unroll
            && phase::time_func("opt/loop_unroll", &fname, Column::Opt, || {
                loop_unroll::run_with(func, keep, passes.unroll_iv_o2)
            })
        {
            check(func, "loop unrolling")?;
            loop_changed = true;
        }
        if loop_changed {
            if passes.constfold {
                phase::time_func("opt/constfold", &fname, Column::Opt, || {
                    constfold::run(func)
                });
                check(func, "post-loop constant folding")?;
            }
            if passes.simplify
                && phase::time_func("opt/simplify", &fname, Column::Opt, || simplify::run(func))
            {
                check(func, "post-loop algebraic simplification")?;
            }
            if passes.known_bits_o2
                && phase::time_func("opt/known_bits", &fname, Column::Opt, || {
                    known_bits::run(func)
                })
            {
                check(func, "post-loop known-bits simplification")?;
            }
            if passes.branch
                && phase::time_func("opt/branch", &fname, Column::Opt, || {
                    branch::run(func, keep)
                })
            {
                check(func, "post-loop branch simplification")?;
            }
            if passes.cmov_o2
                && phase::time_func("opt/cmov", &fname, Column::Opt, || cmov::run(func, keep))
            {
                check(func, "post-loop cmov if-conversion")?;
            }
            if passes.jump_thread_o2
                && phase::time_func("opt/jump_thread", &fname, Column::Opt, || {
                    jump_thread::run(func, keep)
                })
            {
                check(func, "post-loop jump threading")?;
            }
            if passes.gvn || passes.gvn_o2 {
                phase::time_func("opt/gvn", &fname, Column::Opt, || {
                    if passes.gvn_o2 {
                        gvn::run_o2(func)
                    } else {
                        gvn::run(func)
                    }
                });
                check(func, "post-loop value numbering")?;
            }
            if passes.loadelim
                && phase::time_func("opt/loadelim", &fname, Column::Opt, || {
                    loadelim::run(func, &globals)
                })
            {
                check(func, "post-loop load elimination")?;
            }
            if passes.dse
                && phase::time_func("opt/dse", &fname, Column::Opt, || dse::run(func, &globals))
            {
                check(func, "post-loop dead-store elimination")?;
            }
            if passes.licm {
                phase::time_func("opt/licm", &fname, Column::Opt, || {
                    if passes.alias_o2 || passes.base_hoist_o2 || passes.spec_licm_o2 {
                        licm::run_o2_spec(
                            func,
                            &globals,
                            passes.alias_o2,
                            passes.base_hoist_o2,
                            passes.spec_licm_o2,
                        )
                    } else {
                        licm::run(func, &globals)
                    }
                });
                check(func, "post-loop loop-invariant motion")?;
            }
            if passes.dce {
                phase::time_func("opt/dce", &fname, Column::Opt, || dce::run(func, keep));
                check(func, "post-loop dead-code removal")?;
            }
        }
        if passes.cmov_o2
            && phase::time_func("opt/cmov", &fname, Column::Opt, || cmov::run(func, keep))
        {
            check(func, "late cmov if-conversion")?;
        }
        if passes.branch
            && phase::time_func("opt/branch", &fname, Column::Opt, || {
                branch::sink_compares(func)
            })
        {
            check(func, "compare sinking")?;
            if passes.dce {
                phase::time_func("opt/dce", &fname, Column::Opt, || dce::run(func, keep));
                check(func, "dead-code removal")?;
            }
        }
        if passes.licm
            && phase::time_func("opt/licm", &fname, Column::Opt, || {
                if passes.rip_global_o2 {
                    licm::hoist_symbols_with_rip(
                        func,
                        &local,
                        &tls,
                        passes.alias_o2,
                        passes.base_hoist_o2,
                        &rip_direct,
                    )
                } else if passes.alias_o2 || passes.base_hoist_o2 {
                    licm::hoist_symbols_with(
                        func,
                        &local,
                        &tls,
                        passes.alias_o2,
                        passes.base_hoist_o2,
                    )
                } else {
                    licm::hoist_symbols(func, &local, &tls)
                }
            })
        {
            check(func, "symbol address hoisting")?;
        }
        if passes.got_addr_o2
            && phase::time_func("opt/got_addr", &fname, Column::Opt, || {
                got_addr::run(func, &local, &tls)
            })
        {
            check(func, "GOT address reuse")?;
        }
        if passes.licm
            && phase::time_func("opt/licm", &fname, Column::Opt, || {
                licm::hoist_wide_consts(func)
            })
        {
            check(func, "wide constant hoisting")?;
        }
        // M34: needs the register allocator's folding to pay off.
        if passes.regalloc
            && phase::time_func("opt/addrsink", &fname, Column::Opt, || addrsink::run(func))
        {
            check(func, "address copies")?;
        }
    }
    if any_loop_idiom {
        loop_idiom::ensure_intrinsic_decls(module);
    }
    Ok(())
}

fn check(func: &Function, pass: &str) -> Result<(), String> {
    phase::time_func("opt/verify", &func.name, Column::Opt, || {
        verify_function(func)
    })
    .map_err(|e| format!("@{}: after {pass}: {e}", func.name))
}

/// The blocks whose address is taken (GNU `&&label`) in code or in
/// initialized data anywhere in the module, by function. Such a block
/// keeps its label even when no path reaches it.
fn address_taken_blocks(module: &Module) -> HashMap<String, HashSet<String>> {
    let mut out: HashMap<String, HashSet<String>> = HashMap::new();
    let mut add = |f: &str, b: &str| {
        out.entry(f.to_string()).or_default().insert(b.to_string());
    };
    let mut note = |val: &Val| {
        if let Val::BlockAddr(f, b) = val {
            add(f, b);
        }
    };
    for func in &module.funcs {
        for block in &func.blocks {
            for inst in &block.insts {
                super::verify::op_uses(&inst.op)
                    .into_iter()
                    .for_each(&mut note);
            }
            super::verify::term_uses(&block.term)
                .into_iter()
                .for_each(&mut note);
        }
    }
    for global in &module.globals {
        for reloc in global.init.iter().flat_map(|d| &d.relocs) {
            if let RelocTarget::Block(f, b) = &reloc.target {
                out.entry(f.clone()).or_default().insert(b.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
