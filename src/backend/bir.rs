//! BIR, the back end's own intermediate form (docs/BACKEND_DESIGN.md,
//! section 4).
//!
//! A module holds globals with their initializers as bytes plus
//! relocations, and functions made of basic blocks. Every value an
//! instruction produces is an SSA virtual register ([`VReg`]), defined
//! exactly once. Address arithmetic is already reduced to byte offsets
//! ([`Op::PtrOff`] and [`Op::PtrIndex`]), so nothing after the reader needs
//! LLVM's struct types. Named struct types are kept only so the sizes and
//! alignments of memory values can be computed ([`super::layout`]).

use std::fmt;

/// A virtual register: an index into [`Function::vreg_types`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VReg(pub u32);

/// A basic block: an index into [`Function::blocks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u32);

/// A named struct type: an index into [`Module::types`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TypeId(pub u32);

/// A value type or a memory type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Ty {
    Void,
    /// An integer of this many bits: 1, a multiple of 8 up to 128, or 256
    /// (whose constants are limited to the signed 128-bit range).
    Int(u32),
    Ptr,
    F32,
    F64,
    /// The x87 80-bit extended type (`long double`).
    F80,
    /// A vector of `len` elements; hcc writes only `<2 x float>`.
    Vector(u32, Box<Ty>),
    Array(u64, Box<Ty>),
    /// A literal struct type: fields and whether it is packed.
    Struct(Vec<Ty>, bool),
    Named(TypeId),
}

impl Ty {
    pub fn is_int(&self) -> bool {
        matches!(self, Ty::Int(_))
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Ty::F32 | Ty::F64 | Ty::F80)
    }

    /// The bit width of an integer type.
    pub fn int_bits(&self) -> Option<u32> {
        match self {
            Ty::Int(bits) => Some(*bits),
            _ => None,
        }
    }

    /// A first-class aggregate (array, struct, named struct).
    pub fn is_aggregate(&self) -> bool {
        matches!(self, Ty::Array(..) | Ty::Struct(..) | Ty::Named(_))
    }
}

/// One named struct type, `%name = type { ... }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedType {
    pub name: String,
    /// Fields and packing. `None` for an opaque type.
    pub body: Option<(Vec<Ty>, bool)>,
}

/// An operand.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Val {
    Reg(VReg),
    /// The low bits of an integer constant (masked to the type's width;
    /// for `i256`, the low 128 bits of a value that is sign-extended).
    Int(u128),
    /// The bits of a floating constant in the type's own format: 32 bits
    /// for `float`, 64 for `double`, 80 for `x86_fp80`.
    Float(u128),
    /// A `<2 x float>` constant: the two `f32` bit patterns.
    FloatPair(u32, u32),
    Null,
    Undef,
    Poison,
    /// `zeroinitializer`.
    Zero,
    /// The address of a global or function plus a byte offset.
    Sym(String, i64),
    /// The address of block `label` in function `func` (GNU `&&label`).
    BlockAddr(String, String),
}

/// Integer and floating binary operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    SDiv,
    UDiv,
    SRem,
    URem,
    Shl,
    LShr,
    AShr,
    And,
    Or,
    Xor,
    FAdd,
    FSub,
    FMul,
    FDiv,
    FRem,
}

/// Conversions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CastOp {
    Trunc,
    ZExt,
    SExt,
    FpTrunc,
    FpExt,
    FpToUi,
    FpToSi,
    UiToFp,
    SiToFp,
    PtrToInt,
    IntToPtr,
    Bitcast,
}

/// Atomic read-modify-write operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RmwOp {
    Xchg,
    Add,
    Sub,
    And,
    Nand,
    Or,
    Xor,
    Max,
    Min,
    UMax,
    UMin,
}

/// Memory orderings of atomic operations (LLVM Language Reference,
/// "Atomic Memory Ordering Constraints").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ordering {
    Monotonic,
    Acquire,
    Release,
    AcqRel,
    SeqCst,
}

/// Parameter, argument and return attributes that matter to the ABI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArgAttrs {
    pub signext: bool,
    pub zeroext: bool,
    /// `byval`: the size in bytes of the object copied.
    pub byval: Option<u64>,
    /// `sret`: the size in bytes of the result buffer.
    pub sret: Option<u64>,
    pub align: Option<u64>,
}

impl ArgAttrs {
    pub fn is_empty(&self) -> bool {
        *self == ArgAttrs::default()
    }
}

/// Linkage of a global or function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linkage {
    External,
    Internal,
    Private,
    Weak,
    ExternWeak,
    AvailableExternally,
}

/// ELF symbol visibility of a global, function or alias.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Visibility {
    #[default]
    Default,
    Hidden,
    Protected,
}

/// A call target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Callee {
    Direct(String),
    Indirect(Val),
    /// GNU basic `asm` with clobbers and no operands. The template keeps
    /// the IR's `$$` escaping.
    Asm {
        template: Vec<u8>,
        constraints: String,
    },
}

/// The function type written at a call: parameter types and `...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnSig {
    pub ret: Ty,
    pub params: Vec<Ty>,
    pub variadic: bool,
}

/// An operation that may define a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Bin {
        op: BinOp,
        ty: Ty,
        a: Val,
        b: Val,
    },
    FNeg {
        ty: Ty,
        a: Val,
    },
    /// Integer or pointer comparison; `pred` is the LLVM spelling (`eq`,
    /// `ne`, `slt`, `ult`, ...).
    ICmp {
        pred: &'static str,
        ty: Ty,
        a: Val,
        b: Val,
    },
    /// Floating comparison; `pred` is the LLVM spelling (`oeq`, `une`, ...).
    FCmp {
        pred: &'static str,
        ty: Ty,
        a: Val,
        b: Val,
    },
    Cast {
        op: CastOp,
        from: Ty,
        a: Val,
        to: Ty,
    },
    Load {
        ty: Ty,
        ptr: Val,
        align: u64,
        volatile: bool,
        atomic: Option<Ordering>,
    },
    Store {
        ty: Ty,
        val: Val,
        ptr: Val,
        align: u64,
        volatile: bool,
        atomic: Option<Ordering>,
    },
    /// Store `size` zero bytes (an aggregate `zeroinitializer` store).
    MemZero {
        ptr: Val,
        size: u64,
        align: u64,
        volatile: bool,
    },
    /// A stack slot of `size` bytes, times `count` when the slot is dynamic.
    Alloca {
        size: u64,
        count: Option<(Ty, Val)>,
        align: u64,
    },
    /// `base + offset` bytes.
    PtrOff {
        base: Val,
        offset: i64,
    },
    /// `base + index * scale` bytes; `index` is sign-extended from its type.
    PtrIndex {
        base: Val,
        index_ty: Ty,
        index: Val,
        scale: i64,
    },
    Phi {
        ty: Ty,
        incoming: Vec<(Val, BlockId)>,
    },
    Select {
        ty: Ty,
        cond: Val,
        a: Val,
        b: Val,
    },
    Call {
        ret: Ty,
        ret_attrs: ArgAttrs,
        callee: Callee,
        /// Written when the callee is variadic or unprototyped.
        sig: Option<FnSig>,
        args: Vec<(Ty, ArgAttrs, Val)>,
    },
    ExtractValue {
        agg_ty: Ty,
        agg: Val,
        index: u32,
    },
    InsertValue {
        agg_ty: Ty,
        agg: Val,
        val_ty: Ty,
        val: Val,
        index: u32,
    },
    AtomicRmw {
        op: RmwOp,
        ty: Ty,
        ptr: Val,
        val: Val,
        ordering: Ordering,
        volatile: bool,
    },
    /// Result type `{ ty, i1 }`.
    CmpXchg {
        ty: Ty,
        ptr: Val,
        expected: Val,
        new: Val,
        success: Ordering,
        failure: Ordering,
        weak: bool,
        volatile: bool,
    },
    /// `single_thread`: `syncscope("singlethread")`, a signal fence.
    Fence {
        ordering: Ordering,
        single_thread: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inst {
    pub def: Option<VReg>,
    pub op: Op,
}

/// The instruction that ends a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    Ret(Option<(Ty, Val)>),
    Br(BlockId),
    CondBr(Val, BlockId, BlockId),
    Switch {
        ty: Ty,
        val: Val,
        default: BlockId,
        cases: Vec<(u128, BlockId)>,
    },
    IndirectBr {
        addr: Val,
        dests: Vec<BlockId>,
    },
    Unreachable,
}

impl Term {
    pub fn successors(&self) -> Vec<BlockId> {
        match self {
            Term::Ret(_) | Term::Unreachable => Vec::new(),
            Term::Br(to) => vec![*to],
            Term::CondBr(_, then_to, else_to) => vec![*then_to, *else_to],
            Term::Switch { default, cases, .. } => {
                let mut out = vec![*default];
                out.extend(cases.iter().map(|(_, to)| *to));
                out
            }
            Term::IndirectBr { dests, .. } => dests.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// The label as the IR wrote it (without `%` or quotes).
    pub name: String,
    pub insts: Vec<Inst>,
    pub term: Term,
    /// M36: `branch_weights` of a conditional branch's `!prof`
    /// attachment, by the target block's name (so they survive block
    /// renumbering; a pass that retargets the branch drops the hint, as
    /// [`super::blockorder`] then finds no weight for the new target).
    pub weights: Vec<(String, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub ty: Ty,
    pub attrs: ArgAttrs,
    pub reg: VReg,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    pub name: String,
    pub linkage: Linkage,
    pub visibility: Visibility,
    pub ret: Ty,
    pub ret_attrs: ArgAttrs,
    pub params: Vec<Param>,
    pub variadic: bool,
    /// Function attributes as the IR spelled them (`noinline`,
    /// `noreturn`, `memory(none)`, `"target-features"="+cx16"`, ...).
    pub attrs: Vec<String>,
    pub section: Option<String>,
    /// Empty for a declaration.
    pub blocks: Vec<Block>,
    /// The type of each virtual register.
    pub vreg_types: Vec<Ty>,
}

impl Function {
    pub fn is_declaration(&self) -> bool {
        self.blocks.is_empty()
    }
}

/// An address stored in initialized data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelocTarget {
    Sym(String),
    /// A block address (GNU `&&label` in a static initializer).
    Block(String, String),
}

/// `width` bytes at `offset` hold the address of `target` plus `addend`,
/// truncated to `width` bytes when `width` is less than 8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reloc {
    pub offset: u64,
    pub width: u8,
    pub target: RelocTarget,
    pub addend: i64,
}

/// The initial contents of a global: `size` bytes plus relocations.
/// `bytes` holds only a prefix, up to the last byte written; everything
/// after it is zero, so a large zero-filled object costs no memory. The
/// bytes under a relocation are zero.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Data {
    pub size: u64,
    pub bytes: Vec<u8>,
    pub relocs: Vec<Reloc>,
}

impl Data {
    /// The byte at `offset` (zero past the stored prefix).
    pub fn byte(&self, offset: u64) -> u8 {
        self.bytes.get(offset as usize).copied().unwrap_or(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Global {
    pub name: String,
    pub linkage: Linkage,
    pub visibility: Visibility,
    pub thread_local: bool,
    pub constant: bool,
    pub unnamed_addr: bool,
    pub align: u64,
    pub section: Option<String>,
    /// Size of the declared type (used for an external declaration).
    pub size: u64,
    /// `None` for an external declaration.
    pub init: Option<Data>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alias {
    pub name: String,
    pub linkage: Linkage,
    pub visibility: Visibility,
    pub target: String,
    pub offset: i64,
}

/// One entry of `llvm.global_ctors` or `llvm.global_dtors`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Structor {
    pub priority: i32,
    pub func: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Module {
    pub source_filename: Option<String>,
    pub types: Vec<NamedType>,
    pub globals: Vec<Global>,
    pub funcs: Vec<Function>,
    pub aliases: Vec<Alias>,
    pub ctors: Vec<Structor>,
    pub dtors: Vec<Structor>,
    /// Symbols listed in `llvm.used`.
    pub used: Vec<String>,
}

impl fmt::Display for VReg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "%r{}", self.0)
    }
}
