//! Instruction selection for the spill-everything baseline
//! (docs/BACKEND_DESIGN.md, sections 5 to 7).
//!
//! Each BIR operation becomes a short fixed pattern of AT&T-syntax
//! x86-64 instructions: operands are loaded from their stack slots into
//! the scratch registers `%rax`, `%rcx` and `%rdx` (`%r10` and `%r11`
//! for call targets and wide constants), the operation runs at the
//! value's own width, and the result is stored back to its slot. A slot
//! is 8 bytes and holds the value in its low bytes; the bytes above the
//! value's width are unspecified, so every operation reads and writes
//! only the width it needs, and arguments and results the ABI requires
//! extended (`signext`, `zeroext`) are extended explicitly.
//!
//! Covered: integer and pointer values of 1 to 64 bits (milestone M1;
//! the odd widths hcc writes for struct pieces, such as `i24`, since M3),
//! arithmetic, comparisons, conversions, loads and stores, address
//! arithmetic, `select`, `phi`, branches and `switch`, and (since M3)
//! two-element integer aggregates for `extractvalue`, `insertvalue` and
//! returns. Calls, parameters and `va_start` follow the calling
//! convention in [`super::call`]; floating point and `i128` are in
//! [`super::fp`] and [`super::wide`] (M4); stack memory, thread-local
//! addresses, atomics and the remaining intrinsics in [`super::stack`],
//! [`super::atomic`] and [`super::intrin`] (M5), and `indirectbr` here.
//! Anything else is an error naming the construct, never a guess.
//!
//! At `-O1` (milestone M8) some values have a home register instead of a
//! slot ([`super::regalloc`]): the same patterns then read the operand
//! with a register move and write the result with one, and the phi copies
//! of such values run on the edges ([`super::edges`]). Temporary
//! computation still uses the reserved scratch set ([`SCRATCH`]):
//! `%rax`, `%rcx`, `%rdx`, `%r10` and `%r11`. `%r10` and `%r11` are
//! never homes. A live home in `%rax`, `%rcx` or `%rdx` is evicted
//! around the instruction. The leaf homes `%rdi`,
//! `%rsi`, `%r8` and `%r9` are written only when moving a value to or
//! from its home, when setting up a call or a return, or in a pattern
//! already listed in [`super::regalloc::liveness::leaf_clobbers`] (`rep
//! stosb`/`movsb`, wide and floating helpers, atomics, TLS's
//! `__tls_get_addr`). Call arguments in registers are moved in parallel
//! when a destination would overwrite a source still needed.
//!
//! Since milestone M14, [`super::direct`] first tries a register-aware
//! pattern for each instruction at `-O1` (operands read in their homes,
//! frame slots or as immediates, the result written straight to its
//! home); the patterns here are the fallback, and their eviction of
//! `%rax`/`%rcx`/`%rdx` homes is skipped when the emitted text leaves
//! those registers alone.
//!
//! M43/M45b, at `-O0`: a block-local register tracker
//! ([`super::o0_track::O0Tracker`]) maps SSA stack slots and fixed
//! `alloca` user variables to caller-saved registers (`%rax`, `%rcx`,
//! `%rdx`, `%rsi`, `%rdi`, `%r8`, `%r9`), skipping redundant reloads
//! and dropping slot stores for single-block temporaries once every use
//! has been satisfied from a register. An `x86_fp80` is loaded, copied
//! and stored with `fldt` and one 10-byte `fstpt` ([`Gen::load_f80`])
//! so that the `fldt` of its use can take its data from the store.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use super::bir::*;
use super::frame::{is_aggregate, plan, Frame};
use super::layout::{align_up, Layout};
use super::phase::{self, Column};
use super::regalloc::liveness::{is_abi_call, number_positions};
use super::regalloc::{Alloc, TEMP};
use super::verify::{op_uses, term_and_edge_uses};

/// Registers for the first six integer arguments (psABI 3.2.3).
pub(super) const ARG_REGS: [Reg; 6] = [Reg::Di, Reg::Si, Reg::Dx, Reg::Cx, Reg::R8, Reg::R9];

/// An SSE register, `%xmm0` to `%xmm15`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub struct Xmm(pub u8);

impl Xmm {
    /// `%xmm0` through `%xmm15`.
    pub fn name(self) -> &'static str {
        const NAMES: [&str; 16] = [
            "%xmm0", "%xmm1", "%xmm2", "%xmm3", "%xmm4", "%xmm5", "%xmm6", "%xmm7", "%xmm8",
            "%xmm9", "%xmm10", "%xmm11", "%xmm12", "%xmm13", "%xmm14", "%xmm15",
        ];
        NAMES[self.0 as usize]
    }
}

/// Temporary registers instruction selection may overwrite. `%r10` and
/// `%r11` are never homes. `%rax`, `%rcx` and `%rdx` may be homes at
/// `-O1`; a live home there is evicted to a frame slot for the duration
/// of the instruction.
pub(super) const SCRATCH: [Reg; 5] = [Reg::Ax, Reg::Cx, Reg::Dx, Reg::R10, Reg::R11];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reg {
    Ax,
    Cx,
    Dx,
    Si,
    Di,
    R8,
    R9,
    R10,
    R11,
    // Callee-saved: only ever homes of values ([`super::regalloc`]).
    Bx,
    R12,
    R13,
    R14,
    R15,
    /// M25: `%rbp` as a home in a function without a frame pointer
    /// ([`super::fpo`]). Instruction selection writes it under the
    /// placeholder names of [`super::fpo::BP_NAMES`], so that it cannot be
    /// confused with the frame base `N(%rbp)`; the rewrite of the
    /// function's text gives it its real name.
    Bp,
}

impl Reg {
    /// The register's name at `bytes` bytes (1, 2, 4 or 8).
    pub fn name(self, bytes: u32) -> &'static str {
        let names: [&str; 4] = match self {
            Reg::Ax => ["%al", "%ax", "%eax", "%rax"],
            Reg::Cx => ["%cl", "%cx", "%ecx", "%rcx"],
            Reg::Dx => ["%dl", "%dx", "%edx", "%rdx"],
            Reg::Si => ["%sil", "%si", "%esi", "%rsi"],
            Reg::Di => ["%dil", "%di", "%edi", "%rdi"],
            Reg::R8 => ["%r8b", "%r8w", "%r8d", "%r8"],
            Reg::R9 => ["%r9b", "%r9w", "%r9d", "%r9"],
            Reg::R10 => ["%r10b", "%r10w", "%r10d", "%r10"],
            Reg::R11 => ["%r11b", "%r11w", "%r11d", "%r11"],
            Reg::Bx => ["%bl", "%bx", "%ebx", "%rbx"],
            Reg::R12 => ["%r12b", "%r12w", "%r12d", "%r12"],
            Reg::R13 => ["%r13b", "%r13w", "%r13d", "%r13"],
            Reg::R14 => ["%r14b", "%r14w", "%r14d", "%r14"],
            Reg::R15 => ["%r15b", "%r15w", "%r15d", "%r15"],
            Reg::Bp => super::fpo::BP_NAMES,
        };
        match bytes {
            1 => names[0],
            2 => names[1],
            4 => names[2],
            _ => names[3],
        }
    }
}

/// The width in bytes at which an integer or pointer value is computed,
/// and whether it is `i1` (kept as 0 or 1 in a byte). An odd width such
/// as `i24` or `i48` is computed in 32 or 64 bits (see [`odd_bits`]).
pub(super) fn width(ty: &Ty) -> Result<(u32, bool), String> {
    match ty {
        Ty::Int(1) => Ok((1, true)),
        Ty::Int(8) => Ok((1, false)),
        Ty::Int(16) => Ok((2, false)),
        Ty::Int(32) => Ok((4, false)),
        Ty::Int(64) | Ty::Ptr => Ok((8, false)),
        Ty::Int(bits) if odd_bits(ty).is_some() => Ok((if *bits < 32 { 4 } else { 8 }, false)),
        Ty::Int(128) => Err("a 128-bit integer in this position is not supported".into()),
        Ty::Int(bits) => Err(format!("{bits}-bit integers are not supported")),
        Ty::F32 | Ty::F64 | Ty::F80 | Ty::Vector(..) => {
            Err("a floating-point value in this position is not supported".into())
        }
        Ty::Void => Err("a void value".into()),
        _ => Err("an aggregate value in this position is not supported".into()),
    }
}

/// The bytes of a value's slot that a copy moves: an integer's or
/// pointer's [`width`], 4 for `float`, 8 for `double` and `<2 x float>`
/// (moved as raw bits through the integer registers), and 16 for `i128`
/// and `x86_fp80`, which move as a pair (`%rax` low, `%rdx` high).
pub(super) fn move_width(ty: &Ty) -> Result<u32, String> {
    match ty {
        Ty::F32 => Ok(4),
        Ty::F64 => Ok(8),
        Ty::Vector(2, elem) if **elem == Ty::F32 => Ok(8),
        Ty::Vector(..) => Err("this vector type is not supported".into()),
        Ty::F80 | Ty::Int(128) => Ok(16),
        _ => Ok(width(ty)?.0),
    }
}

/// Whether a value of this type is a 16-byte pair (`i128`, `x86_fp80`).
pub(super) fn is_pair(ty: &Ty) -> bool {
    matches!(ty, Ty::F80 | Ty::Int(128))
}

/// Whether a value of this type is computed in an XMM register.
pub(super) fn is_sse(ty: &Ty) -> bool {
    matches!(ty, Ty::F32 | Ty::F64) || matches!(ty, Ty::Vector(2, e) if **e == Ty::F32)
}

/// The bit width of an integer that is a multiple of 8 between 8 and 64
/// but not a register width (`i24`, `i40`, `i48`, `i56`). Its upper
/// container bits are unspecified, so operations that read them extend
/// the value first ([`Gen::normalize`]), and loads and stores touch only
/// its own bytes.
pub(super) fn odd_bits(ty: &Ty) -> Option<u32> {
    match ty {
        Ty::Int(bits @ (24 | 40 | 48 | 56)) => Some(*bits),
        _ => None,
    }
}

/// The bytes a load or store of an integer or pointer type touches.
pub(super) fn mem_bytes(ty: &Ty) -> Result<u32, String> {
    match (odd_bits(ty), ty) {
        (Some(bits), _) => Ok(bits / 8),
        (None, Ty::F80) => Ok(10),
        (None, _) => move_width(ty),
    }
}

/// The AT&T size suffix for a width in bytes.
pub fn suffix(bytes: u32) -> char {
    match bytes {
        1 => 'b',
        2 => 'w',
        4 => 'l',
        _ => 'q',
    }
}

/// A constant's bits as a signed value of `bytes` bytes.
pub(super) fn signed_imm(bits: u128, bytes: u32) -> i64 {
    let shift = 64 - 8 * bytes;
    (((bits as u64) << shift) as i64) >> shift
}

/// Module-wide facts instruction selection needs.
pub struct ModuleInfo {
    /// Symbols defined in this module that cannot be preempted (they may
    /// be addressed `%rip`-relative and called directly).
    pub local: HashSet<String>,
    /// The module's named struct types, for aggregate layouts.
    pub types: Vec<NamedType>,
    /// Thread-local globals, defined here or declared.
    pub thread_locals: HashSet<String>,
    /// The assembler label of each block whose address is taken
    /// (`blockaddress(@func, %label)`), by function and block name.
    pub block_labels: HashMap<(String, String), String>,
    /// Assembler labels of blocks whose address is stored in initialized
    /// data (`blockaddress` in a global initializer). Such a label can be
    /// entered indirectly without any reference in its function's text.
    pub data_block_labels: HashSet<String>,
    /// Leave out a `jmp` to the block that follows. Enabled at every
    /// level since M45 (before that, only with dead-code removal at
    /// `-O1`, and at `-O0` every block ended in its own jump).
    pub fall_through: bool,
    /// Keep values in registers chosen by linear scan
    /// ([`super::regalloc`], `-O1`); at `-O0` every value has a slot.
    pub regalloc: bool,
    /// General `-O2` register allocator (M49, `-O2`).
    pub regalloc_o2: bool,
    /// Loop-invariant table-base and global-load hoisting + remat priority
    /// (M53, `-O2`).
    pub base_hoist_o2: bool,
    /// Pin hoisted loop-invariant rematerialised addresses in unused
    /// callee-saved registers (M56, `-O2`).
    pub hoist_addr_pin_o2: bool,
    /// Reserve `leaf_saved` slots only when needed and omit unused leaf
    /// frames (M53, `-O2`).
    pub leaf_frame_o2: bool,
    /// Honour explicit `TEMP` physical hints for short single-block live
    /// ranges with no clobber (M54, `-O2`).
    pub short_temp_hint_o2: bool,
    /// Separate read (`2*p`) and write (`2*p + 1`) liveness sub-slots in
    /// `-O2` register allocation and coalescing (M58, `-O2`).
    pub use_def_slots_o2: bool,
    /// Emit blocks in [`super::blockorder`]'s order (M30, `-O1`).
    pub layout: bool,
    /// Sibling tail-call optimisation (M48, `-O2`).
    pub tailcall: bool,
    /// Extended addressing-mode and RMW codegen (M48, `-O2`).
    pub addr_fold_o2: bool,
    /// Multi-use same-block `PtrOff` chain folding (M54, `-O2`).
    pub addr_chain_o2: bool,
    /// Single-use non-volatile load folding into `BinOp`/`PtrIndex` and
    /// `and $0xff/$0xffff` to `movzbl`/`movzwl` (M54, `-O2`).
    pub mem_alu_o2: bool,
    /// `-O2` known-bits codegen/peephole cleanups (M51).
    pub known_bits_o2: bool,
    /// `-O2` peephole `lea`-fold liveness across labels and `ret` (M55).
    pub lea_fold_labels_o2: bool,
    /// `-O2` peephole multi-use `leaq` folding across labels/jumps (M56).
    pub lea_fold_multi_o2: bool,
    /// `-O2` peephole return-copy sinking into defining chain (M55).
    pub ret_copy_sink_o2: bool,
    /// `-O2` peephole commutative `OP s, d; movq d, s` folding (M55).
    pub commute_copy_o2: bool,
    pub cmov_o2: bool,
    pub got_addr_o2: bool,
    /// Functions declared or defined `noreturn` in this module.
    pub noreturn: HashSet<String>,
    /// M31: functions whose cold blocks may go to `.text.unlikely`
    /// (defined in the plain `.text` section), with the local symbol that
    /// names their cold part, when one can be made without a clash.
    pub split: HashMap<String, Option<String>>,
}

/// Assembly-safe spelling of a symbol, or an error. A name with other
/// characters (a UCN identifier such as `compte_\u{e9}tranger`, written in
/// UTF-8) is put in double quotes, which the GNU assembler accepts
/// wherever a symbol may appear.
pub fn symbol(name: &str) -> Result<String, String> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'$';
    // `.L` names are the assembler's local labels, which this back end
    // uses for blocks (`.LBB0_1`).
    if name.is_empty() || name.starts_with(".L") {
        return Err(format!("the symbol name '{name}' is not supported yet"));
    }
    if !name.as_bytes()[0].is_ascii_digit() && name.bytes().all(plain) {
        return Ok(name.to_string());
    }
    if name
        .bytes()
        .all(|b| b >= 0x80 || (b.is_ascii_graphic() && b != b'"' && b != b'\\'))
    {
        return Ok(format!("\"{name}\""));
    }
    Err(format!("the symbol name '{name}' is not supported yet"))
}

pub(super) type FoldedLoadCmp = (super::addr::Mem, Option<i64>, Option<u32>, Option<String>);

pub(super) struct Gen<'a> {
    pub(super) func: &'a Function,
    pub(super) frame: Frame,
    /// Values kept in registers (none at `-O0`).
    pub(super) alloc: Alloc,
    pub(super) info: &'a ModuleInfo,
    pub(super) layout: Layout<'a>,
    /// Assembler label prefix for this function's blocks.
    pub(super) prefix: String,
    /// For a variadic function: `va_start`'s `gp_offset` and the offset
    /// from `%rbp` of the first variadic stack argument.
    pub(super) va: Option<(u64, u64, i64)>,
    /// The next number for a local label inside an instruction pattern.
    pub(super) labels: u32,
    /// The block emitted after the current one, when there is one.
    pub(super) next_block: Option<BlockId>,
    /// M35: the less likely edges of conditional branches
    /// ([`super::blockorder::Layout::unlikely`]).
    pub(super) unlikely: std::collections::HashSet<(u32, u32)>,
    /// M35: edge-move code placed after the function's blocks
    /// ([`Gen::defer_trampolines`]).
    pub(super) deferred: String,
    pub(super) out: String,
    /// Index into [`Alloc::call_saves`] for the next ABI call.
    pub(super) call_i: usize,
    /// Homes saved around the current ABI call or instruction, read from
    /// these slots until they are restored.
    pub(super) evac: HashMap<VReg, i64>,
    /// [`TEMP`] homes evicted around the current instruction, and the
    /// position and definition used to decide what to restore.
    evicted: Vec<(Reg, i64)>,
    evict_pos: u32,
    evict_def: Option<VReg>,
    /// Current emission position, matching [`super::regalloc::liveness`].
    pub(super) pos: u32,
    /// The block being emitted.
    pub(super) block: BlockId,
    /// Pointers whose `lea` was skipped because every use is a folded
    /// load or store (M12, `-O1` only).
    pub(super) folded_ptrs: HashMap<VReg, super::addr::Mem>,
    /// Single-use loads (optionally masked by `and`) folded into an
    /// adjacent `icmp` as a memory-operand `cmp`/`test` (M46, `-O1` only).
    pub(super) folded_load_cmp: HashMap<VReg, FoldedLoadCmp>,
    /// Single-use non-volatile loads folded into a same-block `BinOp` or
    /// power-of-two `PtrIndex` (M54, `-O2` only).
    pub(super) folded_load_alu: HashMap<VReg, (super::addr::Mem, u32)>,
    /// Single-use pointer load folded into `jmp *MEM` at block end (M46, `-O1` only).
    pub(super) folded_indirectbr: Option<(VReg, super::addr::Mem)>,
    /// Number of uses of each value (M14, `-O1` only; empty at `-O0`).
    pub(super) uses: Vec<u32>,
    /// Number of uses of each value at `-O0` (M43; empty at `-O1`).
    pub(super) o0_uses: Vec<u32>,
    /// Block-local register tracker at `-O0` (M45b; unused at `-O1`).
    pub(super) o0: super::o0_track::O0Tracker,
    /// `VReg`s whose stack slot was requested via [`Gen::slot`] during the
    /// current instruction at `-O0` (M45b); drained in [`Gen::end_o0_inst`].
    pub(super) o0_slot_reads: std::cell::RefCell<Vec<VReg>>,
    /// Per-function answers for address folding (M18, `-O1` only).
    pub(super) addr: super::addr::AddrFacts,
    /// The intervals by home register and by value (M18, `-O1` only).
    pub(super) homes: super::regalloc::stab::HomeIndex,
    /// A buffer reused by the position queries on [`Gen::homes`].
    pub(super) live_buf: Vec<usize>,
    /// Index of the current instruction in its block.
    pub(super) inst_index: usize,
    /// Skip the next `N` instructions: they were folded into this one (M14/M48).
    pub(super) skip_insts: usize,
    /// True when `func` satisfies function-wide tail-call prerequisites (M48).
    pub(super) tailcall_ok: bool,
    /// True when the last instruction of the current block already emitted a
    /// tail-call epilogue and jump, so `Term::Ret` emits nothing (M48).
    pub(super) tail_called: bool,
    /// A volatile access's lines are open; see [`Gen::close_volatile`].
    pub(super) volatile_open: bool,
    /// M25: this function has no frame pointer ([`super::fpo`]).
    pub(super) fpo: bool,
    /// M25: how many of [`Alloc::def_saves`] have been emitted.
    pub(super) def_saves_done: usize,
}

/// A volatile memory access, which the peephole pass must not fold.
fn is_volatile(op: &Op) -> bool {
    matches!(
        op,
        Op::Load { volatile: true, .. }
            | Op::Store { volatile: true, .. }
            | Op::MemZero { volatile: true, .. }
            | Op::AtomicRmw { volatile: true, .. }
            | Op::CmpXchg { volatile: true, .. }
    )
}

impl Gen<'_> {
    /// End the protected lines of a volatile access (M14).
    fn close_volatile(&mut self) {
        if self.volatile_open {
            self.line(super::peephole::VOLATILE_END);
            self.volatile_open = false;
        }
    }
}

/// The body of one function, from its label to its last instruction.
pub fn function(func: &Function, index: usize, info: &ModuleInfo) -> Result<String, String> {
    phase::time_func("codegen/function", &func.name, Column::Codegen, || {
        function_body(func, index, info)
    })
}

fn function_body(func: &Function, index: usize, info: &ModuleInfo) -> Result<String, String> {
    // M27: the block order positions follow is computed once per function.
    super::regalloc::liveness::with_program_order(func, || function_body_fpo(func, index, info))
}

fn function_body_fpo(func: &Function, index: usize, info: &ModuleInfo) -> Result<String, String> {
    // M25: try without a frame pointer first, and fall back to the usual
    // frame if the text cannot be rewritten ([`super::fpo`]).
    if info.regalloc && super::fpo::eligible(func) {
        if let Ok(text) = function_body_with(func, index, info, true) {
            return Ok(text);
        }
    }
    function_body_with(func, index, info, false)
}

fn function_body_with(
    func: &Function,
    index: usize,
    info: &ModuleInfo,
    no_fp: bool,
) -> Result<String, String> {
    let layout = Layout::new(&info.types);
    // M37: one branch estimate for the register allocator and the block
    // layout.
    let est = info.regalloc.then(|| {
        super::blockorder::Estimate::new(func, &info.noreturn, super::blockorder::Knobs::from_env())
    });
    let alloc = if info.regalloc && info.regalloc_o2 {
        phase::time("codegen/regalloc", || {
            super::regalloc::o2::allocate_with(
                func,
                &info.thread_locals,
                no_fp,
                est.as_ref(),
                info.tailcall,
                info.base_hoist_o2,
                info.hoist_addr_pin_o2,
                info.leaf_frame_o2,
                info.short_temp_hint_o2,
                info.use_def_slots_o2,
            )
        })
    } else if info.regalloc {
        phase::time("codegen/regalloc", || {
            super::regalloc::allocate_in_with(
                func,
                &info.thread_locals,
                no_fp,
                est.as_ref(),
                info.tailcall,
            )
        })
    } else {
        Alloc {
            home: vec![None; func.vreg_types.len()],
            used: Vec::new(),
            leaf_saved: Vec::new(),
            call_saves: Vec::new(),
            intervals: Vec::new(),
            holes: Vec::new(),
            xmm_home: vec![None; func.vreg_types.len()],
            xmm_saved: Vec::new(),
            xmm_call_saves: Vec::new(),
            ..Alloc::default()
        }
    };
    let mut gen = Gen {
        func,
        frame: phase::time("codegen/frame-plan", || {
            plan(
                func,
                &layout,
                &info.thread_locals,
                info.regalloc.then_some(&alloc),
                no_fp && alloc.used.contains(&Reg::Bp),
            )
        })?,
        alloc,
        info,
        layout,
        prefix: format!(".LBB{index}_"),
        va: None,
        labels: 0,
        next_block: None,
        unlikely: std::collections::HashSet::new(),
        deferred: String::new(),
        out: String::new(),
        call_i: 0,
        evac: HashMap::new(),
        evicted: Vec::new(),
        evict_pos: 0,
        evict_def: None,
        pos: 0,
        block: BlockId(0),
        folded_ptrs: HashMap::new(),
        folded_load_cmp: HashMap::new(),
        folded_load_alu: HashMap::new(),
        folded_indirectbr: None,
        uses: Vec::new(),
        o0_uses: Vec::new(),
        o0: super::o0_track::O0Tracker::default(),
        o0_slot_reads: std::cell::RefCell::new(Vec::new()),
        addr: Default::default(),
        homes: Default::default(),
        live_buf: Vec::new(),
        inst_index: 0,
        skip_insts: 0,
        tailcall_ok: info.tailcall && info.regalloc && super::call::func_allows_tailcall(func),
        tail_called: false,
        volatile_open: false,
        fpo: false,
        def_saves_done: 0,
    };
    // The frame pointer goes when `%rbp` holds a value (M25), and (M28)
    // also when it does not, unless that makes more frame accesses need
    // a 32-bit displacement (checked after the rewrite below; the caller
    // then builds the framed version).
    let bp_home = gen.alloc.used.contains(&Reg::Bp);
    gen.fpo = no_fp;
    let (tops, bottoms) = number_positions(func);
    if info.regalloc {
        gen.uses = super::direct::use_counts(func);
        gen.addr = super::addr::AddrFacts::new(
            func,
            &tops,
            info.addr_fold_o2 || info.mem_alu_o2,
            &info.thread_locals,
        );
        gen.homes = super::regalloc::stab::HomeIndex::new(&gen.alloc);
    } else {
        gen.o0_uses = super::direct::use_counts(func);
        gen.o0 = super::o0_track::O0Tracker::new(func, &gen.frame, &gen.o0_uses);
    }
    gen.prologue()?;
    // Record folded addresses before any block is emitted. Inlining
    // (and a newly appended preheader) can put a pointer definition in
    // a later block than a use of it, and emitting the use first would
    // miss the fold and also skip the lea.
    gen.prefold_ptrs();
    let super::blockorder::Layout {
        order,
        cold_from,
        unlikely,
    } = if info.layout && info.regalloc && super::blockorder::selected(&func.name) {
        phase::time("codegen/block-order", || {
            super::blockorder::layout_with(
                func,
                est.as_ref().expect("estimate made with the allocator"),
                super::blockorder::Knobs::from_env(),
            )
        })
    } else {
        let nb = func.blocks.len();
        super::blockorder::Layout {
            order: (0..nb as u32).map(BlockId).collect(),
            cold_from: nb,
            unlikely: std::collections::HashSet::new(),
        }
    };
    gen.unlikely = unlikely;
    // M31: the cold part goes to `.text.unlikely` (the GNU linker gathers
    // those input sections apart from the hot code); a function in a
    // section of its own keeps it, at its end as in M30.
    let cold_part = info.split.get(&func.name);
    let cold_from = match cold_part {
        Some(_) if cold_from > 0 && cold_from < order.len() => cold_from,
        _ => order.len(),
    };
    // M30: blocks may be emitted out of block order, and `call_i` counts
    // ABI calls in block order ([`super::regalloc::Alloc::calls`], one
    // run of positions per block), so each block starts at its own first.
    let call_start: Option<Vec<usize>> = (info.layout && info.regalloc).then(|| {
        let calls = &gen.alloc.calls;
        let mut i = 0;
        (0..func.blocks.len())
            .map(|b| {
                let first = i;
                while i < calls.len() && calls[i] > tops[b] && calls[i] <= bottoms[b] {
                    i += 1;
                }
                first
            })
            .collect()
    });
    for (k, &bid) in order.iter().enumerate() {
        let b = bid.0 as usize;
        let block = &func.blocks[b];
        if k == cold_from {
            // M35: out-of-line edge moves of the hot part stay hot.
            let deferred = std::mem::take(&mut gen.deferred);
            gen.out.push_str(&deferred);
            gen.line("\t.pushsection\t.text.unlikely,\"ax\",@progbits");
            if let Some(Some(sym)) = cold_part {
                gen.line(&format!("\t.type\t{sym}, @function"));
                gen.line(&format!("{sym}:"));
            }
        }
        gen.line(&format!("{}{b}:", gen.prefix));
        gen.block = bid;
        // The last hot block cannot fall through into the cold part.
        gen.next_block = order.get(k + 1).copied().filter(|_| k + 1 != cold_from);
        if let Some(start) = &call_start {
            gen.call_i = start[b];
        }
        if gen.alloc.wrap.iter().any(|w| w.save == b) {
            gen.save_callee_saved(Some(b));
        }
        // Phis share tops[b]; instruction selection treats TEMP homes as
        // not live there, so gen.pos starts at the first instruction
        // position (tops[b] + 1), which is also the terminator of an
        // empty block.
        let mut pos = tops[b] + 1;
        gen.pos = pos;
        // Each phi takes the value its predecessor left in its incoming
        // slot; one with a home already has it there.
        for inst in &block.insts {
            if let (Op::Phi { ty, .. }, Some(def)) = (&inst.op, inst.def) {
                if is_aggregate(ty) {
                    return Err("a phi of an aggregate value is not supported".into());
                }
                if gen.alloc.home_at(def, tops[b]).is_some()
                    || gen.alloc.xmm_home(def).is_some()
                    || gen.alloc.is_direct_phi(def)
                {
                    continue;
                }
                let from = gen.frame.phi_in[&def];
                gen.copy_slot(ty, from, gen.slot(def)?)?;
            }
        }
        gen.folded_load_cmp.clear();
        gen.folded_load_alu.clear();
        gen.folded_indirectbr = None;
        gen.store_defs(tops[b])?;
        for (i, inst) in block.insts.iter().enumerate() {
            if !matches!(inst.op, Op::Phi { .. }) {
                gen.close_volatile();
                gen.sync_holes(pos)?;
                gen.pos = pos;
                gen.inst_index = i;
                gen.pos_region_reloads(pos)?;
                gen.emit_o2_pos_moves(pos)?;
                if inst.def.is_some_and(|d| gen.alloc.o2_is_remat_at(d, pos)) {
                    gen.store_defs(pos)?;
                    pos += 1;
                    continue;
                }
                if gen.skip_insts > 0 {
                    // Emitted with the instruction before it (M14/M48).
                    gen.skip_insts -= 1;
                    gen.store_defs(pos)?;
                    pos += 1;
                    continue;
                }
                if gen.info.regalloc && is_volatile(&inst.op) {
                    // The peephole pass leaves these lines alone.
                    gen.line(super::peephole::VOLATILE_START);
                    gen.volatile_open = true;
                }
                // A fused icmp is emitted with the condbr, so evicting
                // here would save a TEMP home and then drop it in
                // restore_temps (the value dies at this position). The
                // terminator evicts at this position instead.
                let delayed = inst
                    .def
                    .is_some_and(|d| gen.icmp_feeds_condbr(d, gen.block));
                let evict = !delayed && !is_abi_call(&inst.op);
                // M14: a register-aware pattern touches only the result's
                // location, %r10 and %r11, so nothing is evicted.
                if evict && gen.try_direct(inst)? {
                    gen.store_defs(pos)?;
                    pos += 1;
                    continue;
                }
                // M14: emit the general pattern without evicting first; if
                // it never touches %rax/%rcx/%rdx (explicitly or
                // implicitly), the eviction would only have been a store
                // and a reload of homes it leaves alone.
                if evict && gen.info.regalloc && !matches!(inst.op, Op::Call { .. }) {
                    let mark = gen.out.len();
                    let (labels, call_i, evac) = (gen.labels, gen.call_i, gen.evac.clone());
                    gen.inst(inst)?;
                    if !super::direct::uses_scratch(&gen.out[mark..]) {
                        gen.store_defs(pos)?;
                        pos += 1;
                        continue;
                    }
                    gen.out.truncate(mark);
                    gen.labels = labels;
                    gen.call_i = call_i;
                    gen.evac = evac;
                    gen.pos = pos;
                }
                if evict {
                    gen.evict_temps(pos, inst.def)?;
                }
                gen.inst(inst)?;
                gen.end_o0_inst();
                if evict {
                    gen.restore_temps(false)?;
                }
                gen.store_defs(pos)?;
                pos += 1;
            }
        }
        gen.close_volatile();
        // Terminators may use `%rax`. TEMP homes are not live at a
        // block boundary, except a fused icmp's operands, which are
        // still live at the icmp (the previous position).
        gen.sync_holes(pos)?;
        gen.pos = pos;
        debug_assert_eq!(pos, bottoms[b]);
        gen.pos = bottoms[b];
        gen.region_reloads(b)?;
        gen.emit_o2_pos_moves(bottoms[b])?;
        gen.term(BlockId(b as u32), &block.term)?;
        gen.end_o0_inst();
    }
    let deferred = std::mem::take(&mut gen.deferred);
    gen.out.push_str(&deferred);
    if cold_from < order.len() {
        if let Some(Some(sym)) = cold_part {
            gen.line(&format!("\t.size\t{sym}, .-{sym}"));
        }
        gen.line("\t.popsection");
    }
    if gen.def_saves_done != gen.alloc.def_saves.len() {
        return Err("internal error: a call-save store at a definition was not placed".into());
    }
    if gen.fpo {
        // Both bases: stack arguments are already `%rsp`-relative in the
        // framed text, and the rewrite leaves them as they are.
        let framed_far = super::fpo::far_frame_refs(&gen.out, "%rbp")
            + super::fpo::far_frame_refs(&gen.out, "%rsp");
        gen.out = super::fpo::rewrite_with_leaf(&gen.out, gen.frame.size, info.leaf_frame_o2)?;
        if !bp_home && super::fpo::far_frame_refs(&gen.out, "%rsp") > framed_far {
            return Err("the frame pointer stays: wider displacements".into());
        }
    }
    if info.regalloc {
        Ok(phase::time("codegen/peephole", || {
            super::peephole::run_with(
                &gen.out,
                &gen.info.data_block_labels,
                super::peephole::Options {
                    known_bits_o2: gen.info.known_bits_o2,
                    lea_fold_labels_o2: gen.info.lea_fold_labels_o2,
                    lea_fold_multi_o2: gen.info.lea_fold_multi_o2,
                    ret_copy_sink_o2: gen.info.ret_copy_sink_o2,
                    commute_copy_o2: gen.info.commute_copy_o2,
                    cmov_o2: gen.info.cmov_o2,
                    got_addr_o2: gen.info.got_addr_o2,
                },
            )
        }))
    } else {
        Ok(gen.out)
    }
}

impl Gen<'_> {
    /// Whether block `here` ends in a call of a `noreturn` function (only
    /// asked with the M30 layout on, so `-O0` is unchanged).
    fn after_noreturn_call(&self, here: BlockId) -> bool {
        self.info.layout
            && self.info.regalloc
            && self.func.blocks[here.0 as usize]
                .insts
                .last()
                .is_some_and(|i| super::blockorder::calls_noreturn(&i.op, &self.info.noreturn))
    }

    pub(super) fn line(&mut self, text: &str) {
        if !self.info.regalloc {
            self.o0.clear();
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    pub(super) fn ins(&mut self, text: &str) {
        if !self.info.regalloc {
            self.o0.on_ins(text);
        }
        let _ = writeln!(self.out, "\t{text}");
    }

    /// The stack slot of `reg` for writing its definition (does not mark
    /// `reg` as slot-read for M45b store-dropping).
    pub(super) fn def_slot(&self, reg: VReg) -> Result<i64, String> {
        if self.home(reg).is_some() || self.xmm_home(reg).is_some() {
            return Err(format!("internal error: {reg} is in a register"));
        }
        self.frame.slot[reg.0 as usize].ok_or_else(|| format!("{reg} has no slot"))
    }

    pub(super) fn slot(&self, reg: VReg) -> Result<i64, String> {
        if self.home(reg).is_some() || self.xmm_home(reg).is_some() {
            // Every pattern that reaches here must handle homes first.
            return Err(format!("internal error: {reg} is in a register"));
        }
        if !self.info.regalloc {
            self.o0_slot_reads.borrow_mut().push(reg);
        }
        self.frame.slot[reg.0 as usize].ok_or_else(|| format!("{reg} has no slot"))
    }

    pub(super) fn end_o0_inst(&mut self) {
        if !self.info.regalloc {
            let mut reads = self.o0_slot_reads.borrow_mut();
            self.o0.end_inst(&mut self.out, &mut reads);
        }
    }

    /// The general-purpose register `reg` lives in, if it has one.
    pub(super) fn home(&self, reg: VReg) -> Option<Reg> {
        self.alloc.home_at(reg, self.pos)
    }

    /// The SSE register `reg` lives in, if it has one.
    pub(super) fn xmm_home(&self, reg: VReg) -> Option<Xmm> {
        self.alloc.xmm_home(reg)
    }

    /// Save every SSE home to its frame slot. Used around a runtime
    /// helper that is not an ABI call in [`Alloc::xmm_call_saves`].
    pub(super) fn save_xmm_homes(&mut self) -> Vec<(Xmm, i64)> {
        let mut slots = Vec::new();
        for &(reg, at) in &self.frame.xmm_saved.clone() {
            self.ins(&format!("movaps {}, {at}(%rbp)", reg.name()));
            slots.push((reg, at));
        }
        slots
    }

    /// Restore SSE homes saved by [`Gen::save_xmm_homes`], except `keep`.
    pub(super) fn restore_xmm_homes(&mut self, slots: &[(Xmm, i64)], keep: Option<Xmm>) {
        for &(reg, at) in slots {
            if keep == Some(reg) {
                continue;
            }
            self.ins(&format!("movaps {at}(%rbp), {}", reg.name()));
        }
    }

    /// Save [`TEMP`] homes that are live at `pos` so the standing
    /// scratches `%rax`, `%rcx` and `%rdx` are free for this instruction.
    fn evict_temps(&mut self, pos: u32, def: Option<VReg>) -> Result<(), String> {
        self.evac.clear();
        self.evicted.clear();
        self.evict_pos = pos;
        self.evict_def = def;
        let mut pending: Vec<(VReg, Reg, i64)> = Vec::new();
        let mut live = std::mem::take(&mut self.live_buf);
        self.homes.live_across(&TEMP, pos, &mut live);
        for &i in &live {
            let iv = &self.alloc.intervals[i];
            {
                if let Some(r) = self.alloc.home_at(iv.reg, pos) {
                    if TEMP.contains(&r) {
                        let at = self
                            .frame
                            .leaf_saved
                            .iter()
                            .find(|(reg, _)| *reg == r)
                            .map(|(_, at)| *at)
                            .ok_or_else(|| {
                                "internal error: a temp home has no evict slot".to_string()
                            })?;
                        pending.push((iv.reg, r, at));
                    }
                }
            }
        }
        self.live_buf = live;
        for (v, r, at) in pending {
            if !self.evicted.iter().any(|(reg, _)| *reg == r) {
                self.ins(&format!("movq {}, {at}(%rbp)", r.name(8)));
                self.evicted.push((r, at));
            }
            self.evac.insert(v, at);
        }
        Ok(())
    }

    /// Restore evicted [`TEMP`] homes that are still live after this
    /// instruction, unless this instruction just wrote that register.
    /// `after_ret` skips `%rax`, which holds the return value.
    fn restore_temps(&mut self, after_ret: bool) -> Result<(), String> {
        let def_home = self
            .evict_def
            .and_then(|d| self.alloc.home_at(d, self.evict_pos));
        let evicted = self.evicted.clone();
        for (r, at) in evicted {
            if after_ret && r == Reg::Ax {
                continue;
            }
            if def_home == Some(r) {
                continue;
            }
            let still = self.evac.keys().any(|&v| {
                self.alloc.home_at(v, self.evict_pos) == Some(r)
                    && self
                        .homes
                        .of_value(v)
                        .any(|i| self.alloc.intervals[i].end > self.evict_pos)
            });
            if still {
                self.ins(&format!("movq {at}(%rbp), {}", r.name(8)));
            }
        }
        self.evac.clear();
        self.evicted.clear();
        Ok(())
    }

    /// M27/M47: at the end of a loop's preheader, load each value split
    /// around that loop into its register ([`super::regalloc::region`]).
    /// A pointer folded into its uses is never read from a register.
    fn region_reloads(&mut self, b: usize) -> Result<(), String> {
        if self.alloc.regions.is_empty() {
            return Ok(());
        }
        let target = super::regalloc::region::SplitReload::BlockEnd(b);
        let loads: Vec<(VReg, Reg)> = self
            .alloc
            .regions
            .iter()
            .filter(|g| g.reloads.contains(&target))
            .map(|g| (g.reg, g.home))
            .collect();
        for (v, r) in loads {
            if self.folded_ptrs.contains_key(&v) {
                continue;
            }
            let at = self.frame.slot[v.0 as usize]
                .ok_or_else(|| format!("internal error: split value {v} has no slot"))?;
            self.ins(&format!("movq {at}(%rbp), {}", r.name(8)));
        }
        Ok(())
    }

    /// M49: emit a rematerialised SSA value directly into `reg`.
    pub(super) fn emit_remat(
        &mut self,
        remat: &super::regalloc::o2::RematKind,
        reg: Reg,
    ) -> Result<(), String> {
        let r = reg.name(8);
        match remat {
            super::regalloc::o2::RematKind::Imm(value) => {
                if *value == 0 {
                    self.ins(&format!("xorl {0}, {0}", reg.name(4)));
                } else if i32::try_from(*value).is_ok() {
                    self.ins(&format!("movq ${value}, {r}"));
                } else {
                    self.ins(&format!("movabsq ${value}, {r}"));
                }
            }
            super::regalloc::o2::RematKind::Sym(name, offset) => {
                let sym = symbol(name)?;
                if self.info.local.contains(name) {
                    self.ins(&format!("leaq {sym}(%rip), {r}"));
                } else {
                    self.ins(&format!("movq {sym}@GOTPCREL(%rip), {r}"));
                }
                self.add_offset(reg, *offset);
            }
            super::regalloc::o2::RematKind::FixedAlloca(base, offset) => {
                let at =
                    *self.frame.fixed.get(base).ok_or_else(|| {
                        format!("internal error: remat fixed alloca {base} missing")
                    })?;
                let disp = at
                    .checked_add(*offset)
                    .filter(|d| i32::try_from(*d).is_ok())
                    .ok_or_else(|| "remat fixed-alloca offset out of 32-bit range".to_string())?;
                self.ins(&format!("leaq {disp}(%rbp), {r}"));
            }
            super::regalloc::o2::RematKind::BlockAddr(func, block) => {
                let label = self
                    .info
                    .block_labels
                    .get(&(func.clone(), block.clone()))
                    .ok_or_else(|| format!("blockaddress(@{func}, %{block}): no such block"))?;
                self.ins(&format!("leaq {label}(%rip), {r}"));
            }
        }
        Ok(())
    }

    /// M49: emit explicit mid-block split moves scheduled before `pos`.
    fn emit_o2_pos_moves(&mut self, pos: u32) -> Result<(), String> {
        let moves: Vec<super::regalloc::o2::SplitMove> = match self.alloc.o2.as_deref() {
            Some(o2) => o2.pos_moves_at(pos).iter().map(|&(_, m)| m).collect(),
            None => return Ok(()),
        };
        if moves.is_empty() {
            return Ok(());
        }
        self.emit_split_moves(&moves)
    }

    /// M49: emit a batch of explicit split moves in parallel-move order:
    /// 1. Reg -> Slot stores (reading sources before any register changes);
    /// 2. Reg -> Reg parallel moves (breaking cycles with `%r10`, never a home);
    /// 3. Slot/Remat -> Reg reloads.
    pub(super) fn emit_split_moves(
        &mut self,
        moves: &[super::regalloc::o2::SplitMove],
    ) -> Result<(), String> {
        use super::regalloc::o2::MoveLoc;
        let mut regs: Vec<(Reg, Reg)> = Vec::new();
        let mut loads: Vec<(Reg, MoveLoc, VReg)> = Vec::new();
        for &m in moves {
            if self.folded_ptrs.contains_key(&m.vreg) {
                continue;
            }
            match (m.src, m.dst) {
                (MoveLoc::Reg(src), MoveLoc::Slot(v)) => {
                    let at = self.frame.slot[v.0 as usize]
                        .ok_or_else(|| format!("internal error: split value {v} has no slot"))?;
                    self.ins(&format!("movq {}, {at}(%rbp)", src.name(8)));
                }
                (MoveLoc::Reg(src), MoveLoc::Reg(dst)) => {
                    if src != dst {
                        regs.push((dst, src));
                    }
                }
                (src, MoveLoc::Reg(dst)) => {
                    loads.push((dst, src, m.vreg));
                }
                _ => {}
            }
        }
        while !regs.is_empty() {
            let ready = regs
                .iter()
                .position(|(dst, _)| !regs.iter().any(|(_, src)| src == dst));
            match ready {
                Some(i) => {
                    let (dst, src) = regs.remove(i);
                    self.ins(&format!("movq {}, {}", src.name(8), dst.name(8)));
                }
                None => {
                    let src = regs[0].1;
                    let tmp = Reg::R10;
                    self.ins(&format!("movq {}, {}", src.name(8), tmp.name(8)));
                    for item in regs.iter_mut().filter(|(_, s)| *s == src) {
                        item.1 = tmp;
                    }
                }
            }
        }
        for (dst, src, v) in loads {
            match src {
                MoveLoc::Slot(sv) => {
                    let at = self.frame.slot[sv.0 as usize]
                        .ok_or_else(|| format!("internal error: split value {sv} has no slot"))?;
                    self.ins(&format!("movq {at}(%rbp), {}", dst.name(8)));
                }
                MoveLoc::Remat(rv) => {
                    let remat = self
                        .alloc
                        .o2_remat(rv)
                        .cloned()
                        .ok_or_else(|| format!("internal error: missing remat for {rv}"))?;
                    self.emit_remat(&remat, dst)?;
                }
                MoveLoc::Reg(sr) => {
                    if sr != dst {
                        self.ins(&format!("movq {}, {}", sr.name(8), dst.name(8)));
                    }
                }
            }
            let _ = v;
        }
        Ok(())
    }

    /// M47: right before instruction position `pos`, load each value split
    /// into a hot stretch starting at `pos` into its register.
    fn pos_region_reloads(&mut self, pos: u32) -> Result<(), String> {
        if self.alloc.regions.is_empty() {
            return Ok(());
        }
        let target = super::regalloc::region::SplitReload::BeforePos(pos);
        let loads: Vec<(VReg, Reg)> = self
            .alloc
            .regions
            .iter()
            .filter(|g| g.reloads.contains(&target))
            .map(|g| (g.reg, g.home))
            .collect();
        for (v, r) in loads {
            if self.folded_ptrs.contains_key(&v) {
                continue;
            }
            let at = self.frame.slot[v.0 as usize]
                .ok_or_else(|| format!("internal error: split value {v} has no slot"))?;
            self.ins(&format!("movq {at}(%rbp), {}", r.name(8)));
        }
        Ok(())
    }

    /// Spill or reload a split range whose hole begins or ends at `pos`.
    fn sync_holes(&mut self, pos: u32) -> Result<(), String> {
        if self.alloc.holes.is_empty() {
            self.pos = pos;
            return Ok(());
        }
        let prev = self.pos;
        if prev == pos {
            return Ok(());
        }
        // Leaving a hole (was None, now a home): reload. Entering a hole
        // (had a home, now None): spill. The same register is used on
        // both sides, so a hole is just a walk through the slot.
        let regs: Vec<_> = self
            .alloc
            .holes
            .iter()
            .map(|h| h.reg)
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        for v in regs {
            let old = self.alloc.home_at(v, prev);
            let new = self.alloc.home_at(v, pos);
            if old == new {
                continue;
            }
            let at = self.frame.slot[v.0 as usize]
                .ok_or_else(|| format!("internal error: {v} has a hole but no slot"))?;
            if let Some(r) = old {
                self.ins(&format!("movq {}, {at}(%rbp)", r.name(8)));
            }
            if let Some(r) = new {
                self.ins(&format!("movq {at}(%rbp), {}", r.name(8)));
            }
        }
        self.pos = pos;
        Ok(())
    }

    /// Load `val` (of type `ty`) into all 64 bits of `reg`; only the low
    /// `width(ty)` bytes are meaningful.
    pub(super) fn load(&mut self, ty: &Ty, val: &Val, reg: Reg) -> Result<(), String> {
        let bytes = move_width(ty)?;
        if bytes == 16 {
            return Err("a 16-byte value loaded into one register".into());
        }
        let r = reg.name(8);
        match val {
            Val::Reg(v) => {
                if let Some(mem) = self.folded_ptrs.get(v) {
                    let op = mem.operand();
                    self.ins(&format!("leaq {op}, {r}"));
                } else if let Some(at) = self.evac.get(v) {
                    self.ins(&format!("movq {at}(%rbp), {r}"));
                } else if let Some(home) = self.home(*v) {
                    if home != reg {
                        self.ins(&format!("movq {}, {r}", home.name(8)));
                    }
                } else if let Some(xmm) = self.xmm_home(*v) {
                    self.ins(&format!("movq {}, {r}", xmm.name()));
                } else if let Some(remat) = self.alloc.o2_remat(*v).cloned() {
                    self.emit_remat(&remat, reg)?;
                } else if let Some(at) = self.frame.fixed.get(v) {
                    self.ins(&format!("leaq {at}(%rbp), {r}"));
                } else if !self.info.regalloc {
                    if let Some(from) = self.o0.take_vreg(*v, bytes) {
                        self.o0_emit_reg_move(from, reg, bytes);
                    } else {
                        let slot = self.slot(*v)?;
                        self.o0_emit_mem_load(&format!("{slot}(%rbp)"), reg, bytes);
                        self.o0.record_vreg_reload(*v, reg, bytes, slot);
                    }
                } else {
                    let slot = self.slot(*v)?;
                    // A value of 4 bytes or fewer was stored with its own
                    // width, so read back only those bytes. An 8-byte load
                    // of a slot that a narrower store has just written
                    // cannot take its data from that store and waits for it
                    // to reach the cache (SQLite's `btreeHeapPull` loop paid
                    // this on every iteration at -O1; at -O0 it was most of
                    // the time, docs/BACKEND_PROFILE_M41.md). The bits above
                    // a narrow value are unspecified (module comment), so no
                    // pattern uses them. -O1 reads narrow slots this way
                    // since M39, -O0 since M42.
                    let narrow = match bytes {
                        1 => Some("movzbl"),
                        2 => Some("movzwl"),
                        4 => Some("movl"),
                        _ => None,
                    };
                    match narrow {
                        Some(op) => self.ins(&format!("{op} {slot}(%rbp), {}", reg.name(4))),
                        None => self.ins(&format!("movq {slot}(%rbp), {r}")),
                    }
                }
            }
            Val::Int(bits) => {
                let value = signed_imm(*bits, bytes);
                if i32::try_from(value).is_ok() {
                    self.ins(&format!("movq ${value}, {r}"));
                } else {
                    self.ins(&format!("movabsq ${value}, {r}"));
                }
            }
            Val::Null | Val::Undef | Val::Poison | Val::Zero => {
                self.ins(&format!("xorl {0}, {0}", reg.name(4)));
            }
            Val::Sym(name, offset) if self.info.thread_locals.contains(name) => {
                // Computed by `thread_locals` at the start of the instruction.
                let slot = *self
                    .frame
                    .tls
                    .get(name)
                    .ok_or_else(|| format!("@{name}: a thread-local address without a slot"))?;
                self.ins(&format!("movq {slot}(%rbp), {r}"));
                self.add_offset(reg, *offset);
            }
            Val::Sym(name, offset) => {
                let sym = symbol(name)?;
                if self.info.local.contains(name) {
                    self.ins(&format!("leaq {sym}(%rip), {r}"));
                } else {
                    self.ins(&format!("movq {sym}@GOTPCREL(%rip), {r}"));
                }
                self.add_offset(reg, *offset);
            }
            Val::BlockAddr(func, block) => {
                let label = self
                    .info
                    .block_labels
                    .get(&(func.clone(), block.clone()))
                    .ok_or_else(|| format!("blockaddress(@{func}, %{block}): no such block"))?;
                self.ins(&format!("leaq {label}(%rip), {r}"));
            }
            Val::Float(bits) => {
                // The constant's bits, moved like an integer.
                let value = signed_imm(*bits, bytes);
                if i32::try_from(value).is_ok() {
                    self.ins(&format!("movq ${value}, {r}"));
                } else {
                    self.ins(&format!("movabsq ${value}, {r}"));
                }
            }
            Val::FloatPair(lo, hi) => {
                let value = ((u64::from(*hi) << 32) | u64::from(*lo)) as i64;
                self.ins(&format!("movabsq ${value}, {r}"));
            }
        }
        Ok(())
    }

    /// Load a 16-byte value (`i128`, `x86_fp80`) into `lo` and `hi`.
    pub(super) fn load2(&mut self, val: &Val, lo: Reg, hi: Reg) -> Result<(), String> {
        let (l, h) = (lo.name(8), hi.name(8));
        let imm = |reg: &str, value: u64| {
            let value = value as i64;
            if i32::try_from(value).is_ok() {
                format!("movq ${value}, {reg}")
            } else {
                format!("movabsq ${value}, {reg}")
            }
        };
        match val {
            Val::Reg(v) => {
                let slot = self.slot(*v)?;
                self.ins(&format!("movq {slot}(%rbp), {l}"));
                self.ins(&format!("movq {}(%rbp), {h}", slot + 8));
            }
            Val::Int(bits) | Val::Float(bits) => {
                self.ins(&imm(l, *bits as u64));
                self.ins(&imm(h, (*bits >> 64) as u64));
            }
            Val::Null | Val::Undef | Val::Poison | Val::Zero => {
                self.ins(&format!("xorl {0}, {0}", lo.name(4)));
                self.ins(&format!("xorl {0}, {0}", hi.name(4)));
            }
            _ => return Err("this 16-byte constant is not supported".into()),
        }
        Ok(())
    }

    /// Load any non-aggregate value: into `%rax`, or `%rax` and `%rdx`.
    pub(super) fn load_any(&mut self, ty: &Ty, val: &Val) -> Result<(), String> {
        if is_pair(ty) {
            self.load2(val, Reg::Ax, Reg::Dx)
        } else {
            self.load(ty, val, Reg::Ax)
        }
    }

    /// Store `%rax` (and `%rdx` for a pair) to the slot at `slot`.
    pub(super) fn store_any(&mut self, ty: &Ty, slot: i64) -> Result<(), String> {
        let bytes = move_width(ty)?;
        if bytes == 16 {
            self.ins(&format!("movq %rax, {slot}(%rbp)"));
            self.ins(&format!("movq %rdx, {}(%rbp)", slot + 8));
        } else {
            self.ins(&format!(
                "mov{} {}, {slot}(%rbp)",
                suffix(bytes),
                Reg::Ax.name(bytes)
            ));
        }
        Ok(())
    }

    /// Store `%rax` (and `%rdx`) as the value of `def`, if it has a slot.
    pub(super) fn store_def_any(&mut self, def: Option<VReg>, ty: &Ty) -> Result<(), String> {
        if let Some(def) = def.filter(|d| self.home(*d).is_some()) {
            self.store_def(def, Reg::Ax, move_width(ty)?);
            return Ok(());
        }
        if let Some(def) = def.filter(|d| self.xmm_home(*d).is_some()) {
            let n = self.xmm_home(def).expect("checked").0 as u32;
            self.ins(&format!("movq %rax, %xmm{n}"));
            return Ok(());
        }
        if let Some((d, slot)) = def.and_then(|d| self.def_slot(d).ok().map(|s| (d, s))) {
            let bytes = move_width(ty)?;
            if !self.info.regalloc && bytes <= 8 {
                let uses = self.o0_uses.get(d.0 as usize).copied().unwrap_or(0);
                if uses == 0 {
                    return Ok(());
                }
                let start = self.out.len();
                self.store_any(ty, slot)?;
                let end = self.out.len();
                self.o0
                    .record_vreg_store(d, Reg::Ax, bytes, slot, Some((start, end)), uses);
            } else {
                self.store_any(ty, slot)?;
            }
        }
        Ok(())
    }

    /// Copy a value of type `ty` from one slot to another.
    pub(super) fn copy_slot(&mut self, ty: &Ty, from: i64, to: i64) -> Result<(), String> {
        if !self.info.regalloc && *ty == Ty::F80 {
            // M43: one 10-byte store (see [`Gen::load_f80`]).
            self.ins(&format!("fldt {from}(%rbp)"));
            self.ins(&format!("fstpt {to}(%rbp)"));
            return Ok(());
        }
        if is_pair(ty) {
            self.ins(&format!("movq {from}(%rbp), %rax"));
            self.ins(&format!("movq {}(%rbp), %rdx", from + 8));
        } else {
            let bytes = move_width(ty)?;
            self.ins(&format!(
                "mov{} {from}(%rbp), {}",
                suffix(bytes),
                Reg::Ax.name(bytes)
            ));
        }
        self.store_any(ty, to)
    }

    /// M43, at `-O0`: the slot of an `x86_fp80` value, to be copied with
    /// `fldt` and one 10-byte `fstpt` (see [`Gen::load_f80`]); `None` for
    /// a constant, another type, or at `-O1`.
    pub(super) fn f80_slot(&self, ty: &Ty, val: &Val) -> Option<i64> {
        match val {
            Val::Reg(v) if !self.info.regalloc && *ty == Ty::F80 => self.slot(*v).ok(),
            _ => None,
        }
    }

    /// A fresh local label for a pattern with its own branches.
    pub(super) fn label(&mut self) -> String {
        self.labels += 1;
        format!("{}x{}", self.prefix, self.labels)
    }

    pub(super) fn add_offset(&mut self, reg: Reg, offset: i64) {
        let r = reg.name(8);
        if offset == 0 {
        } else if i32::try_from(offset).is_ok() {
            self.ins(&format!("leaq {offset}({r}), {r}"));
        } else {
            self.ins(&format!("movabsq ${offset}, %r11"));
            self.ins(&format!("addq %r11, {r}"));
        }
    }

    pub(super) fn store_def(&mut self, def: VReg, reg: Reg, bytes: u32) {
        if let Some(home) = self.home(def) {
            // The bytes above the value's width are unspecified, as in a
            // slot; a 32-bit move clears them, which is as good.
            if home != reg {
                let b = bytes.min(8);
                self.ins(&format!(
                    "mov{} {}, {}",
                    suffix(b),
                    reg.name(b),
                    home.name(b)
                ));
            }
        } else if let Some(xmm) = self.xmm_home(def) {
            if bytes <= 4 {
                self.ins(&format!("movd {}, {}", reg.name(4), xmm.name()));
            } else {
                self.ins(&format!("movq {}, {}", reg.name(8), xmm.name()));
            }
        } else if let Ok(slot) = self.def_slot(def) {
            if !self.info.regalloc && bytes <= 8 {
                let uses = self.o0_uses.get(def.0 as usize).copied().unwrap_or(0);
                if uses == 0 {
                    return;
                }
                let start = self.out.len();
                self.ins(&format!(
                    "mov{} {}, {slot}(%rbp)",
                    suffix(bytes),
                    reg.name(bytes)
                ));
                let end = self.out.len();
                self.o0
                    .record_vreg_store(def, reg, bytes, slot, Some((start, end)), uses);
            } else {
                self.ins(&format!(
                    "mov{} {}, {slot}(%rbp)",
                    suffix(bytes),
                    reg.name(bytes)
                ));
            }
        }
    }

    /// Sign- or zero-extend the low `bytes` of `reg` to 32 bits (an `i1`
    /// is masked first).
    pub(super) fn extend32(&mut self, reg: Reg, bytes: u32, is_bool: bool, signed: bool) {
        if is_bool {
            self.ins(&format!("andl $1, {}", reg.name(4)));
            if signed {
                self.ins(&format!("negl {}", reg.name(4)));
            }
            return;
        }
        let op = match (bytes, signed) {
            (1, true) => "movsbl",
            (1, false) => "movzbl",
            (2, true) => "movswl",
            (2, false) => "movzwl",
            _ => return,
        };
        self.ins(&format!("{op} {}, {}", reg.name(bytes), reg.name(4)));
    }

    /// Sign- or zero-extend an odd-width integer in `reg` to its 32- or
    /// 64-bit container; other types are left alone.
    pub(super) fn normalize(&mut self, reg: Reg, ty: &Ty, signed: bool) {
        let Some(bits) = odd_bits(ty) else { return };
        let container = if bits < 32 { 32 } else { 64 };
        let shift = container - bits;
        let (s, r) = (suffix(container / 8), reg.name(container / 8));
        self.ins(&format!("shl{s} ${shift}, {r}"));
        let right = if signed { "sar" } else { "shr" };
        self.ins(&format!("{right}{s} ${shift}, {r}"));
    }

    /// Store the value of type `ty` in `%rax` at `(%rcx)`, touching only
    /// its own bytes (`%rax` is clobbered for an odd width).
    pub(super) fn store_mem(&mut self, ty: &Ty) -> Result<(), String> {
        let total = mem_bytes(ty)?;
        let mut at = 0;
        while at < total {
            let piece = [8, 4, 2, 1]
                .into_iter()
                .find(|&p| p <= total - at)
                .unwrap_or(1);
            let dst = if at == 0 {
                "(%rcx)".to_string()
            } else {
                format!("{at}(%rcx)")
            };
            self.ins(&format!(
                "mov{} {}, {dst}",
                suffix(piece),
                Reg::Ax.name(piece)
            ));
            at += piece;
            if at < total {
                self.ins(&format!("shrq ${}, %rax", 8 * piece));
            }
        }
        Ok(())
    }

    /// Load a value of type `ty` from `(%rcx)` into `%rax` (`%rdx` is
    /// clobbered for an odd width, which is zero-extended).
    pub(super) fn load_mem(&mut self, ty: &Ty) -> Result<(), String> {
        let total = mem_bytes(ty)?;
        let bytes = move_width(ty)?;
        if total == bytes {
            let s = suffix(bytes);
            self.ins(&format!("mov{s} (%rcx), {}", Reg::Ax.name(bytes)));
            return Ok(());
        }
        // Pieces from the highest address down, shifted in.
        let mut pieces = Vec::new();
        let mut at = 0;
        while at < total {
            let piece = if total - at >= 4 {
                4
            } else if total - at >= 2 {
                2
            } else {
                1
            };
            pieces.push((at, piece));
            at += piece;
        }
        self.ins("xorl %eax, %eax");
        for (at, piece) in pieces.into_iter().rev() {
            let src = if at == 0 {
                "(%rcx)".to_string()
            } else {
                format!("{at}(%rcx)")
            };
            match piece {
                4 => self.ins(&format!("movl {src}, %edx")),
                2 => self.ins(&format!("movzwl {src}, %edx")),
                _ => self.ins(&format!("movzbl {src}, %edx")),
            }
            self.ins(&format!("shlq ${}, %rax", 8 * piece));
            self.ins("orq %rdx, %rax");
        }
        Ok(())
    }

    /// Store any non-aggregate value in `%rax` (and `%rdx`) at `(%rcx)`.
    pub(super) fn store_mem_any(&mut self, ty: &Ty) -> Result<(), String> {
        match ty {
            Ty::Int(128) => {
                self.ins("movq %rax, (%rcx)");
                self.ins("movq %rdx, 8(%rcx)");
            }
            // An x86_fp80 is 10 bytes in memory (its store size).
            Ty::F80 => {
                self.ins("movq %rax, (%rcx)");
                self.ins("movw %dx, 8(%rcx)");
            }
            _ => self.store_mem(ty)?,
        }
        Ok(())
    }

    /// Load any non-aggregate value from `(%rcx)` into `%rax` (and `%rdx`).
    pub(super) fn load_mem_any(&mut self, ty: &Ty) -> Result<(), String> {
        match ty {
            Ty::Int(128) => {
                self.ins("movq 8(%rcx), %rdx");
                self.ins("movq (%rcx), %rax");
            }
            Ty::F80 => {
                self.ins("movzwl 8(%rcx), %edx");
                self.ins("movq (%rcx), %rax");
            }
            _ => self.load_mem(ty)?,
        }
        Ok(())
    }

    /// The frame offset of an aggregate value, or `None` for one that is
    /// all zero or undefined.
    pub(super) fn agg_base(&self, val: &Val) -> Result<Option<i64>, String> {
        match val {
            Val::Reg(v) => Ok(Some(self.slot(*v)?)),
            Val::Zero | Val::Undef | Val::Poison => Ok(None),
            _ => Err("this aggregate constant is not supported".into()),
        }
    }

    /// The offset and type of element `index` of an aggregate type.
    pub(super) fn element(&self, agg_ty: &Ty, index: u32) -> Result<(u64, Ty), String> {
        match agg_ty {
            Ty::Array(len, elem) => {
                if u64::from(index) >= *len {
                    return Err(format!("array index {index} out of range"));
                }
                Ok((
                    u64::from(index) * self.layout.alloc_size(elem)?,
                    (**elem).clone(),
                ))
            }
            _ => {
                let literal = self.layout.literal(agg_ty)?;
                let (offset, field) = self.layout.field(&literal, u64::from(index))?;
                Ok((offset, field.clone()))
            }
        }
    }

    fn prefold_ptrs(&mut self) {
        if !self.info.regalloc {
            return;
        }
        loop {
            let before = self.folded_ptrs.len();
            type FoldCand = (VReg, Val, i64, Option<(Val, Ty, i64)>);
            let cands: Vec<FoldCand> = self
                .func
                .blocks
                .iter()
                .flat_map(|block| block.insts.iter())
                .filter_map(|inst| {
                    let def = inst.def?;
                    match &inst.op {
                        Op::PtrOff { base, offset } => Some((def, base.clone(), *offset, None)),
                        Op::PtrIndex {
                            base,
                            index_ty,
                            index,
                            scale,
                        } => Some((
                            def,
                            base.clone(),
                            0,
                            Some((index.clone(), index_ty.clone(), *scale)),
                        )),
                        _ => None,
                    }
                })
                .collect();
            for (def, base, offset, index) in &cands {
                if self.folded_ptrs.contains_key(def) {
                    continue;
                }
                let ix = index.as_ref().map(|(i, ty, s)| (i, ty, *s));
                let _ = self.fold_away_ptr(*def, base, *offset, ix);
            }
            if self.folded_ptrs.len() == before {
                break;
            }
        }
    }

    fn inst(&mut self, inst: &Inst) -> Result<(), String> {
        let def = inst.def;
        if !self.info.thread_locals.is_empty() {
            self.thread_locals(op_uses(&inst.op))?;
        }
        match &inst.op {
            Op::Bin { op, ty, a, b } if ty.is_float() || matches!(ty, Ty::Vector(..)) => {
                self.fbin(def, *op, ty, a, b)?
            }
            Op::Bin { op, ty, a, b } if *ty == Ty::Int(128) => self.wbin(def, *op, a, b)?,
            Op::Bin { op, ty, a, b } if *ty == Ty::Int(256) => self.qbin(def, *op, a, b)?,
            Op::Bin { op, ty, a, b } => {
                if self.o0_bin(def, *op, ty, a, b)? {
                    return Ok(());
                }
                self.o0_release_fixed(&[Reg::Ax, Reg::Cx]);
                let (bytes, is_bool) = width(ty)?;
                self.load(ty, a, Reg::Ax)?;
                self.load(ty, b, Reg::Cx)?;
                match op {
                    BinOp::LShr => self.normalize(Reg::Ax, ty, false),
                    BinOp::AShr => self.normalize(Reg::Ax, ty, true),
                    BinOp::UDiv | BinOp::URem | BinOp::SDiv | BinOp::SRem => {
                        let signed = matches!(op, BinOp::SDiv | BinOp::SRem);
                        self.normalize(Reg::Ax, ty, signed);
                        self.normalize(Reg::Cx, ty, signed);
                    }
                    _ => {}
                }
                let result = self.bin(*op, bytes)?;
                if is_bool {
                    self.ins(&format!("andb $1, {}", result.name(1)));
                }
                if let Some(def) = def {
                    self.store_def(def, result, bytes);
                }
            }
            Op::ICmp { pred, ty, a, b } if *ty == Ty::Int(128) => self.wcmp(def, pred, a, b)?,
            Op::ICmp { pred, ty, a, b } if *ty == Ty::Int(256) => self.qcmp(def, pred, a, b)?,
            Op::ICmp { pred, ty, a, b } => {
                // At -O1 an icmp that only feeds this block's condbr is
                // emitted with the branch, so the flags are still live.
                if def.is_some_and(|d| self.icmp_feeds_condbr(d, self.block)) {
                    return Ok(());
                }
                let cc = self.emit_icmp_cmp(pred, ty, a, b)?;
                let dst = if !self.info.regalloc {
                    self.o0_pick_dst(&[])
                } else {
                    Reg::Ax
                };
                self.ins(&format!("set{cc} {}", dst.name(1)));
                if let Some(def) = def {
                    self.store_def(def, dst, 1);
                }
            }
            Op::Cast { op, from, a, to }
                if from.is_float()
                    || to.is_float()
                    || matches!(from, Ty::Vector(..))
                    || matches!(to, Ty::Vector(..)) =>
            {
                self.fcast(def, *op, from, a, to)?
            }
            Op::Cast { op, from, a, to } if *from == Ty::Int(256) || *to == Ty::Int(256) => {
                self.qcast(def, *op, from, a, to)?
            }
            Op::Cast { op, from, a, to } if is_pair(from) || is_pair(to) => {
                self.wcast(def, *op, from, a, to)?
            }
            Op::Cast { op, from, a, to } => {
                if self.o0_cast(def, *op, from, a, to)? {
                    return Ok(());
                }
                self.o0_release_fixed(&[Reg::Ax]);
                self.cast(*op, from, a, to)?;
                if let Some(def) = def {
                    let (bytes, _) = width(to)?;
                    self.store_def(def, Reg::Ax, bytes);
                }
            }
            Op::Load {
                ty,
                ptr,
                atomic,
                volatile,
                ..
            } => {
                if atomic.is_some() {
                    self.atomic_width(ty)?;
                }
                // An aligned load of up to 8 bytes is atomic on x86-64 and
                // every ordering is kept by its loads (Intel SDM vol. 3,
                // 9.1.1 and 9.2.2).
                move_width(ty)?;
                if self.info.regalloc
                    && atomic.is_none()
                    && def.is_some_and(|d| self.xmm_home(d).is_some())
                    && self.load_sse_home(def.unwrap(), ty, ptr)?
                {
                    return Ok(());
                }
                if !self.info.regalloc
                    && *ty == Ty::F80
                    && atomic.is_none()
                    && self.load_f80(def, ptr)?
                {
                    return Ok(());
                }
                if atomic.is_none() && self.o0_load(def, ty, ptr, *volatile)? {
                    return Ok(());
                }
                self.o0_release_fixed(&[Reg::Ax, Reg::Cx]);
                self.load_ptr(ty, ptr)?;
                if *ty == Ty::Int(1) {
                    self.ins("andb $1, %al");
                }
                self.store_def_any(def, ty)?;
            }
            Op::Store {
                ty,
                val,
                ptr,
                atomic,
                volatile,
                ..
            } => {
                if let Some(ordering) = atomic {
                    self.atomic_store(ty, val, ptr, *ordering)?;
                    return Ok(());
                }
                if self.info.regalloc && self.store_sse(ty, val, ptr)? {
                    return Ok(());
                }
                if !self.info.regalloc && *ty == Ty::F80 && self.store_f80(val, ptr)? {
                    return Ok(());
                }
                if self.o0_store(ty, val, ptr, *volatile)? {
                    return Ok(());
                }
                self.o0_release_fixed(&[Reg::Ax, Reg::Cx]);
                if let Some(imm) = self.o0_imm(ty, val) {
                    let (bytes, _) = width(ty)?;
                    if mem_bytes(ty)? == bytes {
                        let s = suffix(bytes);
                        if let Some(addr) = self.folded_addr(ptr) {
                            self.ins(&format!("mov{s} ${imm}, {}", addr.operand()));
                        } else {
                            self.load(&Ty::Ptr, ptr, Reg::Cx)?;
                            self.ins(&format!("mov{s} ${imm}, (%rcx)"));
                        }
                        return Ok(());
                    }
                }
                self.load_any(ty, val)?;
                self.store_ptr(ty, ptr)?;
            }
            Op::MemZero {
                ptr,
                size,
                volatile,
                ..
            } if self.zero_inline(*size, *volatile) => self.inline_zero(ptr, *size)?,
            Op::MemZero { ptr, size, .. } => {
                // `rep stosb` stores %al to (%rdi), %rcx times; the direction
                // flag is clear by the ABI (psABI 3.2.1).
                self.load(&Ty::Ptr, ptr, Reg::Di)?;
                self.ins("xorl %eax, %eax");
                self.ins(&format!("movq ${size}, %rcx"));
                self.ins("rep stosb");
            }
            Op::Alloca { size, count, align } => self.alloca(def, *size, count.as_ref(), *align)?,
            Op::PtrOff { base, offset } => {
                if def.is_some_and(|d| self.fold_away_ptr(d, base, *offset, None)) {
                    return Ok(());
                }
                if self.o0_ptr_off(def, base, *offset)? {
                    return Ok(());
                }
                self.o0_release_fixed(&[Reg::Ax]);
                self.load(&Ty::Ptr, base, Reg::Ax)?;
                self.add_offset(Reg::Ax, *offset);
                if let Some(def) = def {
                    self.store_def(def, Reg::Ax, 8);
                }
            }
            Op::PtrIndex {
                base,
                index_ty,
                index,
                scale,
            } => {
                if def.is_some_and(|d| {
                    self.fold_away_ptr(d, base, 0, Some((index, index_ty, *scale)))
                }) {
                    return Ok(());
                }
                if self.o0_ptr_index(def, base, index_ty, index, *scale)? {
                    return Ok(());
                }
                self.o0_release_fixed(&[Reg::Ax, Reg::Cx, Reg::R11]);
                self.load(&Ty::Ptr, base, Reg::Ax)?;
                self.load(index_ty, index, Reg::Cx)?;
                let (bytes, is_bool) = width(index_ty)?;
                self.normalize(Reg::Cx, index_ty, true);
                if is_bool {
                    self.extend32(Reg::Cx, 1, true, true);
                    self.ins("movslq %ecx, %rcx");
                } else {
                    match bytes {
                        1 => self.ins("movsbq %cl, %rcx"),
                        2 => self.ins("movswq %cx, %rcx"),
                        4 => self.ins("movslq %ecx, %rcx"),
                        _ => {}
                    }
                }
                match *scale {
                    1 | 2 | 4 | 8 => self.ins(&format!("leaq (%rax,%rcx,{scale}), %rax")),
                    s if i32::try_from(s).is_ok() => {
                        self.ins(&format!("imulq ${s}, %rcx, %rcx"));
                        self.ins("addq %rcx, %rax");
                    }
                    s => {
                        self.ins(&format!("movabsq ${s}, %r11"));
                        self.ins("imulq %r11, %rcx");
                        self.ins("addq %rcx, %rax");
                    }
                }
                if let Some(def) = def {
                    self.store_def(def, Reg::Ax, 8);
                }
            }
            Op::Select { ty, cond, a, b } if is_pair(ty) => {
                self.load2(a, Reg::Ax, Reg::Dx)?;
                self.load2(b, Reg::R8, Reg::R9)?;
                self.load(&Ty::Int(1), cond, Reg::Cx)?;
                self.ins("testb $1, %cl");
                self.ins("cmoveq %r8, %rax");
                self.ins("cmoveq %r9, %rdx");
                self.store_def_any(def, ty)?;
            }
            Op::Select { ty, cond, a, b } => {
                let bytes = move_width(ty)?;
                self.load(ty, a, Reg::Ax)?;
                self.load(ty, b, Reg::Cx)?;
                self.load(&Ty::Int(1), cond, Reg::Dx)?;
                self.ins("testb $1, %dl");
                self.ins("cmoveq %rcx, %rax");
                if let Some(def) = def {
                    self.store_def(def, Reg::Ax, bytes);
                }
            }
            Op::Call {
                ret,
                ret_attrs,
                callee,
                sig,
                args,
            } => self.call(def, ret, ret_attrs, callee, sig.as_ref(), args)?,
            Op::Phi { .. } => unreachable!("phis are read at the start of their block"),
            Op::FNeg { ty, a } => self.fneg(def, ty, a)?,
            Op::FCmp { pred, ty, a, b } => self.fcmp(def, pred, ty, a, b)?,
            Op::ExtractValue { agg_ty, agg, index } => {
                let (offset, ty) = self.element(agg_ty, *index)?;
                if is_aggregate(&ty) {
                    return Err("extractvalue of a nested aggregate is not supported".into());
                }
                move_width(&ty)?;
                match self.agg_base(agg)? {
                    // M33: at -O1 the element is read straight from its
                    // frame slot instead of through a %rcx address.
                    Some(base) if self.info.regalloc => {
                        let at = super::addr::Mem::sib(base + offset as i64, "%rbp")
                            .ok_or("an aggregate element beyond a 32-bit frame offset")?;
                        self.load_from(&ty, &at)?;
                    }
                    Some(base) => {
                        self.ins(&format!("leaq {}(%rbp), %rcx", base + offset as i64));
                        self.load_mem_any(&ty)?;
                    }
                    None => {
                        self.ins("xorl %eax, %eax");
                        self.ins("xorl %edx, %edx");
                    }
                }
                self.store_def_any(def, &ty)?;
            }
            Op::InsertValue {
                agg_ty,
                agg,
                val_ty,
                val,
                index,
            } => {
                let def = def.ok_or("an insertvalue without a name")?;
                let (offset, field) = self.element(agg_ty, *index)?;
                if is_aggregate(val_ty) || is_aggregate(&field) {
                    return Err("insertvalue of a nested aggregate is not supported".into());
                }
                if *val_ty != field {
                    return Err("insertvalue: the value's type does not match the element".into());
                }
                let dst = self.slot(def)?;
                let size = align_up(self.layout.alloc_size(agg_ty)?.max(1), 8) as i64;
                match self.agg_base(agg)? {
                    Some(src) => {
                        for k in (0..size).step_by(8) {
                            self.ins(&format!("movq {}(%rbp), %rax", src + k));
                            self.ins(&format!("movq %rax, {}(%rbp)", dst + k));
                        }
                    }
                    None => {
                        self.ins("xorl %eax, %eax");
                        for k in (0..size).step_by(8) {
                            self.ins(&format!("movq %rax, {}(%rbp)", dst + k));
                        }
                    }
                }
                self.load_any(val_ty, val)?;
                self.ins(&format!("leaq {}(%rbp), %rcx", dst + offset as i64));
                self.store_mem_any(val_ty)?;
            }
            Op::AtomicRmw {
                op, ty, ptr, val, ..
            } => self.atomic_rmw(def, *op, ty, ptr, val)?,
            Op::CmpXchg {
                ty,
                ptr,
                expected,
                new,
                ..
            } => self.cmpxchg(def, ty, ptr, expected, new)?,
            Op::Fence {
                ordering,
                single_thread,
            } => {
                // Only a sequentially consistent fence between threads
                // needs an instruction: x86-64 keeps every other ordering
                // (Intel SDM vol. 3, 9.2.2).
                if *ordering == Ordering::SeqCst && !single_thread {
                    self.ins("mfence");
                }
            }
        }
        Ok(())
    }

    /// At `-O0` (M45): an integer or pointer constant that fits in a
    /// signed 32-bit immediate (or narrower for 8/16-bit types), for plain
    /// non-odd widths up to 8 bytes. `i1` constants are masked to 0 or 1.
    pub(super) fn o0_imm(&self, ty: &Ty, val: &Val) -> Option<i32> {
        if self.info.regalloc || odd_bits(ty).is_some() || is_pair(ty) {
            return None;
        }
        if !matches!(ty, Ty::Int(_) | Ty::Ptr) {
            return None;
        }
        let (bytes, is_bool) = width(ty).ok()?;
        match val {
            Val::Int(bits) => {
                if is_bool {
                    Some((*bits & 1) as i32)
                } else {
                    i32::try_from(signed_imm(*bits, bytes)).ok()
                }
            }
            Val::Null | Val::Undef | Val::Poison | Val::Zero => Some(0),
            _ => None,
        }
    }

    /// `%rax op= %rcx` at `bytes` bytes; returns the register holding the
    /// result.
    fn bin(&mut self, op: BinOp, bytes: u32) -> Result<Reg, String> {
        let s = suffix(bytes);
        let (a, c) = (Reg::Ax.name(bytes), Reg::Cx.name(bytes));
        let simple = match op {
            BinOp::Add => Some("add"),
            BinOp::Sub => Some("sub"),
            BinOp::And => Some("and"),
            BinOp::Or => Some("or"),
            BinOp::Xor => Some("xor"),
            _ => None,
        };
        if let Some(name) = simple {
            self.ins(&format!("{name}{s} {c}, {a}"));
            return Ok(Reg::Ax);
        }
        match op {
            BinOp::Mul => {
                // There is no two-operand 8-bit imul; the low byte of a
                // 32-bit product is the same.
                let b = bytes.max(2);
                let s = suffix(b);
                self.ins(&format!("imul{s} {}, {}", Reg::Cx.name(b), Reg::Ax.name(b)));
                Ok(Reg::Ax)
            }
            BinOp::Shl | BinOp::LShr | BinOp::AShr => {
                let name = match op {
                    BinOp::Shl => "shl",
                    BinOp::LShr => "shr",
                    _ => "sar",
                };
                self.ins(&format!("{name}{s} %cl, {a}"));
                Ok(Reg::Ax)
            }
            BinOp::SDiv | BinOp::SRem | BinOp::UDiv | BinOp::URem => {
                let signed = matches!(op, BinOp::SDiv | BinOp::SRem);
                // 8-bit division is widened to 32 bits (its remainder would
                // land in %ah).
                let b = if bytes == 1 {
                    self.extend32(Reg::Ax, 1, false, signed);
                    self.extend32(Reg::Cx, 1, false, signed);
                    4
                } else {
                    bytes
                };
                let s = suffix(b);
                if signed {
                    self.ins(match b {
                        2 => "cwtd",
                        4 => "cltd",
                        _ => "cqto",
                    });
                    self.ins(&format!("idiv{s} {}", Reg::Cx.name(b)));
                } else {
                    self.ins("xorl %edx, %edx");
                    self.ins(&format!("div{s} {}", Reg::Cx.name(b)));
                }
                Ok(if matches!(op, BinOp::SDiv | BinOp::UDiv) {
                    Reg::Ax
                } else {
                    Reg::Dx
                })
            }
            _ => Err("a floating-point operation on integers".into()),
        }
    }

    /// Leave the converted value in `%rax`.
    fn cast(&mut self, op: CastOp, from: &Ty, a: &Val, to: &Ty) -> Result<(), String> {
        let (fb, from_bool) = width(from)?;
        let (tb, to_bool) = width(to)?;
        self.load(from, a, Reg::Ax)?;
        match op {
            // An odd-width integer's container may hold stray high bits.
            CastOp::ZExt | CastOp::IntToPtr => self.normalize(Reg::Ax, from, false),
            CastOp::SExt => self.normalize(Reg::Ax, from, true),
            _ => {}
        }
        match op {
            CastOp::Trunc | CastOp::PtrToInt | CastOp::IntToPtr | CastOp::Bitcast if tb <= fb => {
                if to_bool {
                    self.ins("andb $1, %al");
                }
            }
            CastOp::ZExt | CastOp::PtrToInt | CastOp::IntToPtr | CastOp::Bitcast => {
                self.extend32(Reg::Ax, fb, from_bool, false);
                if tb == 8 && fb <= 4 {
                    // Writing a 32-bit register clears the upper half.
                    self.ins("movl %eax, %eax");
                }
            }
            CastOp::SExt => {
                self.extend32(Reg::Ax, fb, from_bool, true);
                if tb == 8 && fb <= 4 {
                    self.ins("movslq %eax, %rax");
                }
            }
            CastOp::Trunc => return Err("a truncation to a wider type".into()),
            _ => return Err("a floating-point conversion on integers".into()),
        }
        Ok(())
    }

    pub(super) fn jump(&mut self, to: BlockId) {
        if self.info.fall_through && self.next_block == Some(to) {
            return;
        }
        let label = format!("{}{}", self.prefix, to.0);
        self.ins(&format!("jmp {label}"));
    }

    /// The `icmp` a fused conditional branch at the end of `here` reads.
    fn fused_icmp(&self, here: BlockId) -> (&'static str, Ty, Val, Val) {
        let inst = self.func.blocks[here.0 as usize]
            .insts
            .iter()
            .rev()
            .find(|i| !matches!(i.op, Op::Phi { .. }))
            .expect("icmp_feeds_condbr");
        match &inst.op {
            Op::ICmp { pred, ty, a, b } => (*pred, ty.clone(), a.clone(), b.clone()),
            _ => unreachable!("icmp_feeds_condbr"),
        }
    }

    /// M25: store the values defined at `pos` that keep their save slot
    /// valid for the ABI calls they cross
    /// ([`super::regalloc::Alloc::def_saves`]).
    fn store_defs(&mut self, pos: u32) -> Result<(), String> {
        let saves = &self.alloc.def_saves;
        let from = saves.partition_point(|&(p, _)| p < pos);
        let to = saves.partition_point(|&(p, _)| p <= pos);
        self.def_saves_done += to - from;
        for i in from..to {
            let v = self.alloc.def_saves[i].1;
            let reg = self
                .alloc
                .home(v)
                .ok_or_else(|| "internal error: a stored value has no home".to_string())?;
            let at = self
                .frame
                .leaf_saved
                .iter()
                .find(|(r, _)| *r == reg)
                .map(|(_, at)| *at)
                .ok_or_else(|| "internal error: a leaf home has no save slot".to_string())?;
            self.ins(&format!("movq {}, {at}(%rbp)", reg.name(8)));
        }
        Ok(())
    }

    fn term(&mut self, here: BlockId, term: &Term) -> Result<(), String> {
        // M31: nothing runs after a call of a `noreturn` function, so the
        // jump (and the phi copies) that follow it in the IR are left out
        // at `-O1`.
        if matches!(term, Term::Br(_)) && self.after_noreturn_call(here) {
            // A tail-called `noreturn` call leaves the flag set; clear it so
            // a later cold block keeps its branch and phi copies.
            self.tail_called = false;
            return Ok(());
        }
        // A fused icmp's operands may still live in TEMP homes at the
        // icmp (the previous position). `edges` copies phi incomings
        // through `%rax` before the branch, which would clobber those
        // homes; evict them first so load() can read the evac slots.
        let fused =
            matches!(term, Term::CondBr(Val::Reg(v), _, _) if self.icmp_feeds_condbr(*v, here));
        let mut targets = term.successors();
        targets.sort();
        targets.dedup();
        // M14: first try without evicting; keep that if the code before
        // the branch leaves %rax/%rcx/%rdx alone.
        let mark = self.out.len();
        let mut moves = Vec::new();
        let mut done = false;
        // The general compare loads through %rax/%rcx, which could
        // overwrite an operand's TEMP home before reading it, so the
        // shortcut needs a compare that reads the operands in place.
        let direct = self.info.regalloc && fused && {
            let (pred, ty, a, b) = self.fused_icmp(here);
            let saved = self.pos;
            self.pos -= 1;
            let plan = if self.has_folded_load_cmp(&a, &b) {
                Ok(Some((
                    0,
                    "",
                    super::direct::Loc::I(0),
                    super::direct::Loc::I(0),
                )))
            } else {
                self.direct_cmp_plan(pred, &ty, &a, &b)
            };
            self.pos = saved;
            plan?.is_some()
        };
        if direct {
            let labels = self.labels;
            if !self.info.thread_locals.is_empty() {
                self.thread_locals(term_and_edge_uses(self.func, here, term))?;
            }
            moves = self.edges(here, &targets)?;
            if super::direct::uses_scratch(&self.out[mark..]) {
                self.out.truncate(mark);
                self.labels = labels;
            } else {
                done = true;
            }
        }
        if !done {
            if fused {
                self.evict_temps(self.pos - 1, None)?;
            }
            if !self.info.thread_locals.is_empty() {
                self.thread_locals(term_and_edge_uses(self.func, here, term))?;
            }
            moves = self.edges(here, &targets)?;
        }
        let mut tramps = Vec::new();
        match term {
            Term::Ret(value) => {
                if self.tail_called {
                    self.tail_called = false;
                } else {
                    self.ret(value.as_ref())?;
                    self.restore_saved();
                    if self.fpo {
                        self.line(super::fpo::LEAVE);
                    } else {
                        self.ins("leave");
                    }
                    self.ins("ret");
                }
            }
            Term::Br(to) => {
                if self.tail_called {
                    self.tail_called = false;
                } else {
                    self.goto(*to, &moves, &tramps)?;
                }
            }
            Term::CondBr(cond, then_to, else_to) => {
                let fused = if let Val::Reg(v) = cond {
                    if self.icmp_feeds_condbr(*v, here) {
                        let (pred, ty, a, b) = self.fused_icmp(here);
                        // Evicted at the start of term(), before
                        // edges() could clobber a TEMP home. The
                        // compare runs here so the flags last until
                        // the jcc.
                        let icmp_pos = self.pos - 1;
                        let saved = self.pos;
                        self.pos = icmp_pos;
                        let cc = self.emit_icmp_cmp(pred, &ty, &a, &b)?;
                        self.end_o0_inst();
                        self.pos = saved;
                        Some(cc)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let (if_true, if_false) = if let Some(cc) = fused {
                    (cc, Self::invert_cc(cc))
                } else {
                    match self.term_loc(&Ty::Int(1), cond) {
                        // M14: test the i1 where it lives.
                        Some(l) => self.ins(&format!("testb $1, {}", l.text(1))),
                        None => {
                            self.load(&Ty::Int(1), cond, Reg::Ax)?;
                            self.ins("testb $1, %al");
                        }
                    }
                    ("ne", "e")
                };
                let has = |to: &BlockId| moves.iter().any(|(t, _, _, _)| t == to);
                if then_to == else_to {
                    self.goto(*else_to, &moves, &tramps)?;
                } else if self.info.fall_through
                    && self.next_block == Some(*then_to)
                    && !has(then_to)
                {
                    // M14: the true edge falls through to the next block,
                    // so branch away on false (no jcc over a jmp).
                    let label = self.target(*else_to, &moves, &mut tramps);
                    self.ins(&format!("j{if_false} {label}"));
                    if self.info.regalloc
                        && !tramps.is_empty()
                        && self.unlikely.contains(&(here.0, else_to.0))
                    {
                        // M35: the unlikely false edge's moves go out of
                        // line, so the true edge still falls through.
                        let out_of_line = std::mem::take(&mut tramps);
                        self.goto(*then_to, &moves, &tramps)?;
                        self.defer_trampolines(&moves, out_of_line)?;
                    } else {
                        self.goto(*then_to, &moves, &tramps)?;
                    }
                } else if has(then_to)
                    && !has(else_to)
                    && self.info.fall_through
                    && self.info.regalloc
                    && self.next_block == Some(*else_to)
                    && self.unlikely.contains(&(here.0, then_to.0))
                {
                    // M35: the likely false edge falls through to the
                    // next block; the unlikely true edge's moves go out
                    // of line.
                    let label = self.target(*then_to, &moves, &mut tramps);
                    self.ins(&format!("j{if_true} {label}"));
                    let out_of_line = std::mem::take(&mut tramps);
                    self.goto(*else_to, &moves, &tramps)?;
                    self.defer_trampolines(&moves, out_of_line)?;
                } else if has(then_to) && !has(else_to) {
                    // Branch away on false and make the moves inline: a
                    // loop's back edge then costs one jump.
                    self.ins(&format!("j{if_false} {}{}", self.prefix, else_to.0));
                    self.goto(*then_to, &moves, &tramps)?;
                } else {
                    let label = self.target(*then_to, &moves, &mut tramps);
                    self.ins(&format!("j{if_true} {label}"));
                    self.goto(*else_to, &moves, &tramps)?;
                }
            }
            Term::Switch {
                ty,
                val,
                default,
                cases,
            } if *ty == Ty::Int(128) => {
                self.load2(val, Reg::Ax, Reg::Dx)?;
                for (value, to) in cases {
                    let next = self.label();
                    self.load2(&Val::Int(*value), Reg::Cx, Reg::R8)?;
                    self.ins("cmpq %rcx, %rax");
                    self.ins(&format!("jne {next}"));
                    self.ins("cmpq %r8, %rdx");
                    let label = self.target(*to, &moves, &mut tramps);
                    self.ins(&format!("je {label}"));
                    self.line(&format!("{next}:"));
                }
                self.goto(*default, &moves, &tramps)?;
            }
            Term::Switch {
                ty,
                val,
                default,
                cases,
            } => {
                let (bytes, _) = width(ty)?;
                // M14: compare the value where it lives when it is in a
                // register that the edge copies above do not touch.
                let reg = match self.term_loc(ty, val) {
                    Some(super::direct::Loc::R(r)) => r,
                    _ => {
                        self.load(ty, val, Reg::Ax)?;
                        self.normalize(Reg::Ax, ty, false);
                        Reg::Ax
                    }
                };
                // M15: a jump table or a compare tree at -O1.
                if self.info.regalloc
                    && self.switch_shaped(ty, reg, *default, cases, &moves, &mut tramps)?
                {
                    return self.trampolines(&moves, tramps);
                }
                let a = reg.name(bytes).to_string();
                let s = suffix(bytes);
                for (value, to) in cases {
                    let imm = signed_imm(*value, bytes);
                    if i32::try_from(imm).is_ok() {
                        self.ins(&format!("cmp{s} ${imm}, {a}"));
                    } else {
                        self.ins(&format!("movabsq ${imm}, %rcx"));
                        self.ins(&format!("cmpq %rcx, {a}"));
                    }
                    let label = self.target(*to, &moves, &mut tramps);
                    self.ins(&format!("je {label}"));
                }
                self.goto(*default, &moves, &tramps)?;
            }
            Term::IndirectBr { addr, .. } => {
                // The phi copies for every destination are already made
                // (the phis of an `indirectbr` target have no home).
                if !moves.is_empty() {
                    return Err("internal error: register moves on an indirectbr edge".into());
                }
                if let (Val::Reg(v), Some((d, mem))) = (addr, &self.folded_indirectbr) {
                    if *v == *d {
                        let op = mem.operand();
                        self.ins(&format!("jmp *{op}"));
                        return self.trampolines(&moves, tramps);
                    }
                }
                match self.term_loc(&Ty::Ptr, addr) {
                    // M14: jump through the home register or slot.
                    Some(l) => self.ins(&format!("jmp *{}", l.text(8))),
                    None => {
                        self.load(&Ty::Ptr, addr, Reg::Ax)?;
                        self.ins("jmp *%rax");
                    }
                }
            }
            Term::Unreachable => self.ins("ud2"),
        }
        self.trampolines(&moves, tramps)
    }
}

impl Gen<'_> {
    /// Compare `a` and `b` of type `ty` and leave the flags of `a - b`.
    /// Returns the `setcc` / `jcc` suffix for `pred`.
    pub(super) fn emit_icmp_cmp(
        &mut self,
        pred: &str,
        ty: &Ty,
        a: &Val,
        b: &Val,
    ) -> Result<&'static str, String> {
        if self.info.regalloc {
            if let Some(cc) = self.direct_cmp(pred, ty, a, b)? {
                return Ok(cc);
            }
        } else if let Some(cc) = self.o0_icmp_cmp(pred, ty, a, b)? {
            return Ok(cc);
        }
        let (bytes, is_bool) = width(ty)?;
        let cc = condition(pred)?;
        let signed = matches!(cc, "l" | "le" | "g" | "ge");
        if !(is_bool && signed) {
            let s = suffix(bytes);
            let r = Reg::Ax.name(bytes);
            if let Some(imm) = self.o0_imm(ty, b) {
                self.load(ty, a, Reg::Ax)?;
                if imm == 0 {
                    self.ins(&format!("test{s} {r}, {r}"));
                } else {
                    self.ins(&format!("cmp{s} ${imm}, {r}"));
                }
                return Ok(cc);
            }
            if let Some(imm) = self.o0_imm(ty, a) {
                self.load(ty, b, Reg::Ax)?;
                if imm == 0 {
                    self.ins(&format!("test{s} {r}, {r}"));
                } else {
                    self.ins(&format!("cmp{s} ${imm}, {r}"));
                }
                return Ok(super::direct::swap_cc(cc));
            }
        }
        self.load(ty, a, Reg::Ax)?;
        self.load(ty, b, Reg::Cx)?;
        self.normalize(Reg::Ax, ty, signed);
        self.normalize(Reg::Cx, ty, signed);
        if is_bool && signed {
            // A signed i1 is 0 or -1.
            self.ins("negb %al");
            self.ins("negb %cl");
        }
        let s = suffix(bytes);
        self.ins(&format!(
            "cmp{s} {}, {}",
            Reg::Cx.name(bytes),
            Reg::Ax.name(bytes)
        ));
        Ok(cc)
    }
}

/// The `setcc` / `jcc` condition for an `icmp` predicate.
pub(super) fn condition(pred: &str) -> Result<&'static str, String> {
    Ok(match pred {
        "eq" => "e",
        "ne" => "ne",
        "ugt" => "a",
        "uge" => "ae",
        "ult" => "b",
        "ule" => "be",
        "sgt" => "g",
        "sge" => "ge",
        "slt" => "l",
        "sle" => "le",
        other => return Err(format!("unknown icmp predicate '{other}'")),
    })
}
