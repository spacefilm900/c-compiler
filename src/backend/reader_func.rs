//! Read function declarations and bodies into BIR (LLVM Language
//! Reference, "Functions" and "Instruction Reference").
//!
//! Values are renumbered as virtual registers in order of first mention,
//! so a `phi` may name a value defined later. Every name must be defined
//! exactly once by the end of the body, and every label used must be
//! defined. `getelementptr` becomes [`Op::PtrIndex`] steps for its
//! variable indices and one [`Op::PtrOff`] for the sum of its constant
//! ones; an aggregate `zeroinitializer` store becomes [`Op::MemZero`].

use super::bir::*;
use super::fasthash::FastMap;
use super::lex::Tok;
use super::reader::{describe, Reader, Res};

/// Per-function name tables.
struct Body {
    vregs: FastMap<String, VReg>,
    defined: Vec<bool>,
    types: Vec<Ty>,
    blocks: FastMap<String, BlockId>,
    block_names: Vec<String>,
    block_bodies: Vec<Option<(Vec<Inst>, Term)>>,
    /// Blocks in the order they are defined.
    order: Vec<BlockId>,
    /// M36: `!prof` branch weights of the last conditional branch read,
    /// then of each block (true weight, false weight).
    pending_prof: Option<(u32, u32)>,
    prof: FastMap<BlockId, (u32, u32)>,
}

impl Body {
    fn vreg(&mut self, name: &str) -> VReg {
        if let Some(reg) = self.vregs.get(name) {
            return *reg;
        }
        let reg = self.fresh(Ty::Void);
        self.defined[reg.0 as usize] = false;
        self.vregs.insert(name.to_string(), reg);
        reg
    }

    fn fresh(&mut self, ty: Ty) -> VReg {
        let reg = VReg(self.types.len() as u32);
        self.types.push(ty);
        self.defined.push(true);
        reg
    }

    fn block(&mut self, name: &str) -> BlockId {
        if let Some(id) = self.blocks.get(name) {
            return *id;
        }
        let id = BlockId(self.block_names.len() as u32);
        self.block_names.push(name.to_string());
        self.block_bodies.push(None);
        self.blocks.insert(name.to_string(), id);
        id
    }
}

const ORDERINGS: [(&str, Ordering); 5] = [
    ("monotonic", Ordering::Monotonic),
    ("acquire", Ordering::Acquire),
    ("release", Ordering::Release),
    ("acq_rel", Ordering::AcqRel),
    ("seq_cst", Ordering::SeqCst),
];

const ICMP: [&str; 10] = [
    "eq", "ne", "ugt", "uge", "ult", "ule", "sgt", "sge", "slt", "sle",
];

const FCMP: [&str; 16] = [
    "false", "oeq", "ogt", "oge", "olt", "ole", "one", "ord", "ueq", "ugt", "uge", "ult", "ule",
    "une", "uno", "true",
];

fn bin_op(word: &str) -> Option<BinOp> {
    Some(match word {
        "add" => BinOp::Add,
        "sub" => BinOp::Sub,
        "mul" => BinOp::Mul,
        "sdiv" => BinOp::SDiv,
        "udiv" => BinOp::UDiv,
        "srem" => BinOp::SRem,
        "urem" => BinOp::URem,
        "shl" => BinOp::Shl,
        "lshr" => BinOp::LShr,
        "ashr" => BinOp::AShr,
        "and" => BinOp::And,
        "or" => BinOp::Or,
        "xor" => BinOp::Xor,
        "fadd" => BinOp::FAdd,
        "fsub" => BinOp::FSub,
        "fmul" => BinOp::FMul,
        "fdiv" => BinOp::FDiv,
        "frem" => BinOp::FRem,
        _ => return None,
    })
}

fn cast_op(word: &str) -> Option<CastOp> {
    Some(match word {
        "trunc" => CastOp::Trunc,
        "zext" => CastOp::ZExt,
        "sext" => CastOp::SExt,
        "fptrunc" => CastOp::FpTrunc,
        "fpext" => CastOp::FpExt,
        "fptoui" => CastOp::FpToUi,
        "fptosi" => CastOp::FpToSi,
        "uitofp" => CastOp::UiToFp,
        "sitofp" => CastOp::SiToFp,
        "ptrtoint" => CastOp::PtrToInt,
        "inttoptr" => CastOp::IntToPtr,
        "bitcast" => CastOp::Bitcast,
        _ => return None,
    })
}

fn rmw_op(word: &str) -> Option<RmwOp> {
    Some(match word {
        "xchg" => RmwOp::Xchg,
        "add" => RmwOp::Add,
        "sub" => RmwOp::Sub,
        "and" => RmwOp::And,
        "nand" => RmwOp::Nand,
        "or" => RmwOp::Or,
        "xor" => RmwOp::Xor,
        "max" => RmwOp::Max,
        "min" => RmwOp::Min,
        "umax" => RmwOp::UMax,
        "umin" => RmwOp::UMin,
        _ => return None,
    })
}

/// Function attributes accepted as single words.
const FN_WORDS: [&str; 9] = [
    "noinline",
    "alwaysinline",
    "noreturn",
    "cold",
    "hot",
    "nounwind",
    "optsize",
    "minsize",
    "naked",
];

impl Reader {
    /// Parameter, argument or return attributes.
    fn arg_attrs(&mut self) -> Res<ArgAttrs> {
        let mut attrs = ArgAttrs::default();
        loop {
            if self.eat_word("signext") {
                attrs.signext = true;
            } else if self.eat_word("zeroext") {
                attrs.zeroext = true;
            } else if self.eat_word("noundef")
                || self.eat_word("noalias")
                || self.eat_word("nocapture")
            {
            } else if self.is_word("byval") || self.is_word("sret") {
                let byval = self.eat_word("byval");
                if !byval {
                    self.next();
                }
                self.expect_punct('(')?;
                let ty = self.parse_type()?;
                self.expect_punct(')')?;
                let size = self.layout().alloc_size(&ty).or_else(|e| self.err(e))?;
                if byval {
                    attrs.byval = Some(size);
                } else {
                    attrs.sret = Some(size);
                }
            } else if self.eat_word("align") {
                attrs.align = Some(self.expect_u64()?);
            } else {
                return Ok(attrs);
            }
        }
    }

    /// Function attributes after the parameter list.
    fn fn_attrs(&mut self, decl_line: Option<usize>) -> Res<(Vec<String>, Option<String>)> {
        let mut attrs = Vec::new();
        let mut section = None;
        loop {
            if let Some(line) = decl_line {
                if self.line() != line || matches!(self.peek(), Tok::Eof) {
                    break;
                }
            } else if self.is_punct('{') {
                break;
            }
            match self.peek().clone() {
                Tok::Word(w) if FN_WORDS.contains(&w.as_str()) => {
                    self.next();
                    attrs.push(w);
                }
                Tok::Word(w) if w == "unnamed_addr" || w == "local_unnamed_addr" => {
                    self.next();
                }
                Tok::Word(w) if w == "memory" => {
                    self.next();
                    self.expect_punct('(')?;
                    let what = match self.next() {
                        Tok::Word(what) => what,
                        other => return self.err(format!("unexpected {}", describe(&other))),
                    };
                    self.expect_punct(')')?;
                    attrs.push(format!("memory({what})"));
                }
                Tok::Word(w) if w == "section" => {
                    self.next();
                    section = Some(String::from_utf8_lossy(&self.expect_str()?).into_owned());
                }
                Tok::Str(key) => {
                    self.next();
                    self.expect_punct('=')?;
                    let value = self.expect_str()?;
                    let key = String::from_utf8_lossy(&key).into_owned();
                    let value = String::from_utf8_lossy(&value).into_owned();
                    if key != "target-features" {
                        return self.err(format!("function attribute \"{key}\" is not supported"));
                    }
                    attrs.push(format!("\"{key}\"=\"{value}\""));
                }
                other => {
                    return self.err(format!(
                        "function attribute {} is not supported by hcc's own native back-end",
                        describe(&other)
                    ))
                }
            }
        }
        Ok((attrs, section))
    }

    /// `declare` or `define` after the keyword.
    pub(super) fn function(&mut self, define: bool) -> Res<Function> {
        let line = self.line();
        let linkage = self.linkage()?;
        let visibility = self.visibility();
        self.eat_word("dso_local");
        let ret_attrs = self.arg_attrs()?;
        let ret = self.parse_type()?;
        let name = self.expect_global()?;
        self.expect_punct('(')?;
        let mut body = Body {
            vregs: FastMap::default(),
            defined: Vec::new(),
            types: Vec::new(),
            blocks: FastMap::default(),
            block_names: Vec::new(),
            block_bodies: Vec::new(),
            order: Vec::new(),
            pending_prof: None,
            prof: FastMap::default(),
        };
        let mut params = Vec::new();
        let mut variadic = false;
        if !self.eat_punct(')') {
            loop {
                if *self.peek() == Tok::Ellipsis {
                    self.next();
                    variadic = true;
                    self.expect_punct(')')?;
                    break;
                }
                let ty = self.parse_type()?;
                let attrs = self.arg_attrs()?;
                let reg = if let Tok::Local(pname) = self.peek().clone() {
                    self.next();
                    if body.vregs.contains_key(&pname) {
                        return self.err(format!("parameter '%{pname}' defined twice"));
                    }
                    let reg = body.vreg(&pname);
                    body.defined[reg.0 as usize] = true;
                    body.types[reg.0 as usize] = ty.clone();
                    reg
                } else {
                    body.fresh(ty.clone())
                };
                params.push(Param { ty, attrs, reg });
                if self.eat_punct(')') {
                    break;
                }
                self.expect_punct(',')?;
            }
        }
        let (attrs, section) = self.fn_attrs(if define { None } else { Some(line) })?;
        let mut func = Function {
            name,
            linkage,
            visibility,
            ret,
            ret_attrs,
            params,
            variadic,
            attrs,
            section,
            blocks: Vec::new(),
            vreg_types: Vec::new(),
        };
        if define {
            self.expect_punct('{')?;
            self.body(&mut body, &func)?;
            for (name, reg) in &body.vregs {
                if !body.defined[reg.0 as usize] {
                    return self.err(format!(
                        "'%{name}' is used in @{} but never defined",
                        func.name
                    ));
                }
            }
            func.blocks = self.ordered_blocks(&mut body, &func.name)?;
        }
        func.vreg_types = body.types;
        Ok(func)
    }

    /// The blocks in definition order, with every block reference
    /// renumbered to match.
    fn ordered_blocks(&self, body: &mut Body, func: &str) -> Res<Vec<Block>> {
        if let Some(index) = body.block_bodies.iter().position(Option::is_none) {
            return self.err(format!(
                "label '%{}' is used in @{func} but never defined",
                body.block_names[index]
            ));
        }
        let mut remap = vec![BlockId(0); body.order.len()];
        for (new, old) in body.order.iter().enumerate() {
            remap[old.0 as usize] = BlockId(new as u32);
        }
        let map = |id: &mut BlockId| *id = remap[id.0 as usize];
        let mut blocks = Vec::with_capacity(body.order.len());
        for old in body.order.clone() {
            let (mut insts, mut term) = body.block_bodies[old.0 as usize]
                .take()
                .unwrap_or_else(|| unreachable!("every block was checked above"));
            let weights = match (&term, body.prof.get(&old)) {
                (Term::CondBr(_, a, b), Some(&(wa, wb))) if a != b => vec![
                    (body.block_names[a.0 as usize].clone(), wa),
                    (body.block_names[b.0 as usize].clone(), wb),
                ],
                _ => Vec::new(),
            };
            for inst in &mut insts {
                if let Op::Phi { incoming, .. } = &mut inst.op {
                    incoming.iter_mut().for_each(|(_, id)| map(id));
                }
            }
            match &mut term {
                Term::Ret(_) | Term::Unreachable => {}
                Term::Br(to) => map(to),
                Term::CondBr(_, a, b) => {
                    map(a);
                    map(b);
                }
                Term::Switch { default, cases, .. } => {
                    map(default);
                    cases.iter_mut().for_each(|(_, to)| map(to));
                }
                Term::IndirectBr { dests, .. } => dests.iter_mut().for_each(map),
            }
            blocks.push(Block {
                name: body.block_names[old.0 as usize].clone(),
                insts,
                term,
                weights,
            });
        }
        Ok(blocks)
    }

    fn local_val(&mut self, body: &mut Body, ty: &Ty) -> Res<Val> {
        self.parse_value_with(ty, &mut |_, name| Ok(Val::Reg(body.vreg(&name))))
    }

    fn typed_val(&mut self, body: &mut Body) -> Res<(Ty, Val)> {
        let ty = self.parse_type()?;
        let val = self.local_val(body, &ty)?;
        Ok((ty, val))
    }

    /// M36: `!prof !{!"branch_weights", i32 T, i32 F}` after a
    /// conditional branch (LLVM Language Reference, metadata attachments;
    /// only this inline form is read).
    fn branch_weights(&mut self) -> Res<(u32, u32)> {
        self.expect_punct('!')?;
        self.expect_word("prof")?;
        self.expect_punct('!')?;
        self.expect_punct('{')?;
        self.expect_punct('!')?;
        if self.expect_str()? != b"branch_weights" {
            return self.err("expected \"branch_weights\"");
        }
        let mut w = [0u32; 2];
        for x in &mut w {
            self.expect_punct(',')?;
            self.expect_word("i32")?;
            *x = u32::try_from(self.expect_u64()?)
                .or_else(|_| self.err("a branch weight must fit in 32 bits"))?;
        }
        self.expect_punct('}')?;
        Ok((w[0], w[1]))
    }

    fn label_ref(&mut self, body: &mut Body) -> Res<BlockId> {
        self.expect_word("label")?;
        match self.next() {
            Tok::Local(name) => Ok(body.block(&name)),
            other => self.err(format!("expected a label, found {}", describe(&other))),
        }
    }

    fn ordering(&mut self) -> Res<Ordering> {
        if let Tok::Word(w) = self.peek().clone() {
            if let Some((_, ord)) = ORDERINGS.iter().find(|(name, _)| *name == w) {
                self.next();
                return Ok(*ord);
            }
        }
        self.err(format!(
            "expected a memory ordering, found {}",
            describe(self.peek())
        ))
    }

    fn opt_align(&mut self, default: u64) -> Res<u64> {
        if self.eat_punct(',') {
            self.expect_word("align")?;
            return self.expect_u64();
        }
        Ok(default)
    }

    fn body(&mut self, body: &mut Body, func: &Function) -> Res<()> {
        let mut current: Option<(BlockId, Vec<Inst>)> = None;
        loop {
            match self.peek().clone() {
                Tok::Punct('}') => {
                    self.next();
                    if current.is_some() {
                        return self.err(format!(
                            "the last block of @{} has no terminator",
                            func.name
                        ));
                    }
                    if body.block_bodies.is_empty() {
                        return self.err("a function body needs at least one block");
                    }
                    return Ok(());
                }
                Tok::LabelDef(name) => {
                    self.next();
                    if current.is_some() {
                        return self.err(format!("block before '{name}:' has no terminator"));
                    }
                    let id = body.block(&name);
                    if body.block_bodies[id.0 as usize].is_some() {
                        return self.err(format!("label '{name}' defined twice"));
                    }
                    current = Some((id, Vec::new()));
                }
                _ => {
                    let Some((id, insts)) = current.as_mut() else {
                        return self.err("instruction outside a block (missing label)");
                    };
                    let id = *id;
                    if let Some(term) = self.terminator(body, func)? {
                        let insts = std::mem::take(insts);
                        body.block_bodies[id.0 as usize] = Some((insts, term));
                        if let Some(w) = body.pending_prof.take() {
                            body.prof.insert(id, w);
                        }
                        current = None;
                        body.order.push(id);
                    } else {
                        self.instruction(body, insts)?;
                    }
                }
            }
        }
    }

    /// Parse a terminator if the next instruction is one.
    fn terminator(&mut self, body: &mut Body, func: &Function) -> Res<Option<Term>> {
        let Tok::Word(word) = self.peek().clone() else {
            return Ok(None);
        };
        let term = match word.as_str() {
            "ret" => {
                self.next();
                if self.eat_word("void") {
                    Term::Ret(None)
                } else {
                    let (ty, val) = self.typed_val(body)?;
                    if ty != func.ret {
                        return self.err("return type does not match the function");
                    }
                    Term::Ret(Some((ty, val)))
                }
            }
            "br" => {
                self.next();
                if self.is_word("label") {
                    Term::Br(self.label_ref(body)?)
                } else {
                    self.expect_word("i1")?;
                    let cond = self.local_val(body, &Ty::Int(1))?;
                    self.expect_punct(',')?;
                    let then_to = self.label_ref(body)?;
                    self.expect_punct(',')?;
                    let else_to = self.label_ref(body)?;
                    if self.eat_punct(',') {
                        body.pending_prof = Some(self.branch_weights()?);
                    }
                    Term::CondBr(cond, then_to, else_to)
                }
            }
            "switch" => {
                self.next();
                let (ty, val) = self.typed_val(body)?;
                self.expect_punct(',')?;
                let default = self.label_ref(body)?;
                self.expect_punct('[')?;
                let mut cases = Vec::new();
                while !self.eat_punct(']') {
                    let case_ty = self.parse_type()?;
                    let Val::Int(bits) = self.local_val(body, &case_ty)? else {
                        return self.err("a switch case must be an integer constant");
                    };
                    self.expect_punct(',')?;
                    cases.push((bits, self.label_ref(body)?));
                }
                Term::Switch {
                    ty,
                    val,
                    default,
                    cases,
                }
            }
            "indirectbr" => {
                self.next();
                let (_, addr) = self.typed_val(body)?;
                self.expect_punct(',')?;
                self.expect_punct('[')?;
                let mut dests = Vec::new();
                while !self.eat_punct(']') {
                    dests.push(self.label_ref(body)?);
                    self.eat_punct(',');
                }
                Term::IndirectBr { addr, dests }
            }
            "unreachable" => {
                self.next();
                Term::Unreachable
            }
            _ => return Ok(None),
        };
        Ok(Some(term))
    }

    fn instruction(&mut self, body: &mut Body, insts: &mut Vec<Inst>) -> Res<()> {
        let def_name = if let Tok::Local(name) = self.peek().clone() {
            self.next();
            self.expect_punct('=')?;
            Some(name)
        } else {
            None
        };
        let op_word = match self.next() {
            Tok::Word(w) => w,
            other => {
                return self.err(format!(
                    "expected an instruction, found {}",
                    describe(&other)
                ))
            }
        };
        let (op, ty) = self.operation(&op_word, body, insts)?;
        match def_name {
            Some(name) => {
                if ty == Ty::Void {
                    return self.err(format!("'%{name}' names an instruction with no value"));
                }
                let reg = body.vreg(&name);
                if body.defined[reg.0 as usize] {
                    return self.err(format!("'%{name}' defined twice"));
                }
                body.defined[reg.0 as usize] = true;
                body.types[reg.0 as usize] = ty;
                insts.push(Inst { def: Some(reg), op });
            }
            None => {
                if ty != Ty::Void && !matches!(op, Op::Call { .. }) {
                    return self.err(format!("the result of '{op_word}' is not named"));
                }
                insts.push(Inst { def: None, op });
            }
        }
        Ok(())
    }

    /// One non-terminator operation and the type of its result.
    fn operation(&mut self, word: &str, body: &mut Body, insts: &mut Vec<Inst>) -> Res<(Op, Ty)> {
        if let Some(op) = bin_op(word) {
            while self.eat_word("nuw") || self.eat_word("nsw") || self.eat_word("exact") {}
            let ty = self.parse_type()?;
            let a = self.local_val(body, &ty)?;
            self.expect_punct(',')?;
            let b = self.local_val(body, &ty)?;
            return Ok((
                Op::Bin {
                    op,
                    ty: ty.clone(),
                    a,
                    b,
                },
                ty,
            ));
        }
        if let Some(op) = cast_op(word) {
            let (from, a) = self.typed_val(body)?;
            self.expect_word("to")?;
            let to = self.parse_type()?;
            return Ok((
                Op::Cast {
                    op,
                    from,
                    a,
                    to: to.clone(),
                },
                to,
            ));
        }
        match word {
            "fneg" => {
                let (ty, a) = self.typed_val(body)?;
                Ok((Op::FNeg { ty: ty.clone(), a }, ty))
            }
            "icmp" | "fcmp" => {
                let pred = match self.next() {
                    Tok::Word(p) => p,
                    other => {
                        return self
                            .err(format!("expected a predicate, found {}", describe(&other)))
                    }
                };
                let table: &[&'static str] = if word == "icmp" { &ICMP } else { &FCMP };
                let Some(pred) = table.iter().copied().find(|p| *p == pred) else {
                    return self.err(format!("unknown predicate '{pred}'"));
                };
                let (ty, a) = self.typed_val(body)?;
                self.expect_punct(',')?;
                let b = self.local_val(body, &ty)?;
                let op = if word == "icmp" {
                    Op::ICmp { pred, ty, a, b }
                } else {
                    Op::FCmp { pred, ty, a, b }
                };
                Ok((op, Ty::Int(1)))
            }
            "load" => {
                let atomic = self.eat_word("atomic");
                let volatile = self.eat_word("volatile");
                let ty = self.parse_type()?;
                self.expect_punct(',')?;
                self.expect_word("ptr")?;
                let ptr = self.local_val(body, &Ty::Ptr)?;
                let ordering = if atomic { Some(self.ordering()?) } else { None };
                let default = self.layout().align(&ty).or_else(|e| self.err(e))?;
                let align = self.opt_align(default)?;
                if ty.is_aggregate() {
                    return self
                        .err("aggregate loads are not supported by hcc's own native back-end");
                }
                Ok((
                    Op::Load {
                        ty: ty.clone(),
                        ptr,
                        align,
                        volatile,
                        atomic: ordering,
                    },
                    ty,
                ))
            }
            "store" => {
                let atomic = self.eat_word("atomic");
                let volatile = self.eat_word("volatile");
                let (ty, val) = self.typed_val(body)?;
                self.expect_punct(',')?;
                self.expect_word("ptr")?;
                let ptr = self.local_val(body, &Ty::Ptr)?;
                let ordering = if atomic { Some(self.ordering()?) } else { None };
                let default = self.layout().align(&ty).or_else(|e| self.err(e))?;
                let align = self.opt_align(default)?;
                if ty.is_aggregate() {
                    if val != Val::Zero || atomic {
                        return self.err("only zeroinitializer aggregate stores are supported");
                    }
                    let size = self.layout().alloc_size(&ty).or_else(|e| self.err(e))?;
                    return Ok((
                        Op::MemZero {
                            ptr,
                            size,
                            align,
                            volatile,
                        },
                        Ty::Void,
                    ));
                }
                Ok((
                    Op::Store {
                        ty,
                        val,
                        ptr,
                        align,
                        volatile,
                        atomic: ordering,
                    },
                    Ty::Void,
                ))
            }
            "alloca" => {
                let ty = self.parse_type()?;
                let size = self.layout().alloc_size(&ty).or_else(|e| self.err(e))?;
                let mut align = self.layout().align(&ty).or_else(|e| self.err(e))?;
                let mut count = None;
                while self.eat_punct(',') {
                    if self.eat_word("align") {
                        align = self.expect_u64()?;
                    } else {
                        count = Some(self.typed_val(body)?);
                    }
                }
                Ok((Op::Alloca { size, count, align }, Ty::Ptr))
            }
            "getelementptr" => self.gep(body, insts),
            "phi" => {
                let ty = self.parse_type()?;
                let mut incoming = Vec::new();
                loop {
                    self.expect_punct('[')?;
                    let val = self.local_val(body, &ty)?;
                    self.expect_punct(',')?;
                    let block = match self.next() {
                        Tok::Local(name) => body.block(&name),
                        other => {
                            return self
                                .err(format!("expected a label, found {}", describe(&other)))
                        }
                    };
                    self.expect_punct(']')?;
                    incoming.push((val, block));
                    if !self.eat_punct(',') {
                        break;
                    }
                }
                Ok((
                    Op::Phi {
                        ty: ty.clone(),
                        incoming,
                    },
                    ty,
                ))
            }
            "select" => {
                self.expect_word("i1")?;
                let cond = self.local_val(body, &Ty::Int(1))?;
                self.expect_punct(',')?;
                let (ty, a) = self.typed_val(body)?;
                self.expect_punct(',')?;
                let (_, b) = self.typed_val(body)?;
                Ok((
                    Op::Select {
                        ty: ty.clone(),
                        cond,
                        a,
                        b,
                    },
                    ty,
                ))
            }
            "call" | "tail" => {
                if word == "tail" {
                    self.expect_word("call")?;
                }
                self.call(body)
            }
            "extractvalue" => {
                let (agg_ty, agg) = self.typed_val(body)?;
                self.expect_punct(',')?;
                let index = self.expect_u64()?;
                let Ok(index) = u32::try_from(index) else {
                    return self.err("aggregate index out of range");
                };
                let ty = self.member_type(&agg_ty, index)?;
                Ok((Op::ExtractValue { agg_ty, agg, index }, ty))
            }
            "insertvalue" => {
                let (agg_ty, agg) = self.typed_val(body)?;
                self.expect_punct(',')?;
                let (val_ty, val) = self.typed_val(body)?;
                self.expect_punct(',')?;
                let index = self.expect_u64()?;
                let Ok(index) = u32::try_from(index) else {
                    return self.err("aggregate index out of range");
                };
                Ok((
                    Op::InsertValue {
                        agg_ty: agg_ty.clone(),
                        agg,
                        val_ty,
                        val,
                        index,
                    },
                    agg_ty,
                ))
            }
            "atomicrmw" => {
                let volatile = self.eat_word("volatile");
                let op_name = match self.next() {
                    Tok::Word(w) => w,
                    other => return self.err(format!("unexpected {}", describe(&other))),
                };
                let Some(op) = rmw_op(&op_name) else {
                    return self.err(format!("atomicrmw '{op_name}' is not supported"));
                };
                self.expect_word("ptr")?;
                let ptr = self.local_val(body, &Ty::Ptr)?;
                self.expect_punct(',')?;
                let (ty, val) = self.typed_val(body)?;
                let ordering = self.ordering()?;
                let _ = self.opt_align(0)?;
                Ok((
                    Op::AtomicRmw {
                        op,
                        ty: ty.clone(),
                        ptr,
                        val,
                        ordering,
                        volatile,
                    },
                    ty,
                ))
            }
            "cmpxchg" => {
                let weak = self.eat_word("weak");
                let volatile = self.eat_word("volatile");
                self.expect_word("ptr")?;
                let ptr = self.local_val(body, &Ty::Ptr)?;
                self.expect_punct(',')?;
                let (ty, expected) = self.typed_val(body)?;
                self.expect_punct(',')?;
                let (_, new) = self.typed_val(body)?;
                let success = self.ordering()?;
                let failure = self.ordering()?;
                let _ = self.opt_align(0)?;
                let result = Ty::Struct(vec![ty.clone(), Ty::Int(1)], false);
                Ok((
                    Op::CmpXchg {
                        ty,
                        ptr,
                        expected,
                        new,
                        success,
                        failure,
                        weak,
                        volatile,
                    },
                    result,
                ))
            }
            "fence" => {
                let single_thread = self.eat_word("syncscope");
                if single_thread {
                    self.expect_punct('(')?;
                    if self.expect_str()? != b"singlethread" {
                        return self.err("only syncscope(\"singlethread\") is supported");
                    }
                    self.expect_punct(')')?;
                }
                let ordering = self.ordering()?;
                Ok((
                    Op::Fence {
                        ordering,
                        single_thread,
                    },
                    Ty::Void,
                ))
            }
            _ => self.err(format!(
                "instruction '{word}' is not supported by hcc's own native back-end"
            )),
        }
    }

    fn member_type(&self, agg: &Ty, index: u32) -> Res<Ty> {
        let lit = self.layout().literal(agg).or_else(|e| self.err(e))?;
        match lit {
            Ty::Struct(fields, _) => fields
                .get(index as usize)
                .cloned()
                .map_or_else(|| self.err("field index out of range"), Ok),
            Ty::Array(_, elem) => Ok(*elem),
            _ => self.err("extractvalue from a non-aggregate"),
        }
    }

    /// `getelementptr` after the keyword.
    fn gep(&mut self, body: &mut Body, insts: &mut Vec<Inst>) -> Res<(Op, Ty)> {
        self.eat_word("inbounds");
        let elem = self.parse_type()?;
        self.expect_punct(',')?;
        self.expect_word("ptr")?;
        let mut cur = self.local_val(body, &Ty::Ptr)?;
        let mut offset = 0i64;
        let mut ty = elem;
        let mut first = true;
        while self.eat_punct(',') {
            let (index_ty, index) = self.typed_val(body)?;
            let bits = index_ty
                .int_bits()
                .map_or_else(|| self.err("bad index type"), Ok)?;
            let (scale, next_ty) = if first {
                (
                    self.layout().alloc_size(&ty).or_else(|e| self.err(e))?,
                    ty.clone(),
                )
            } else {
                match &ty {
                    Ty::Array(_, inner) | Ty::Vector(_, inner) => {
                        let inner = (**inner).clone();
                        (
                            self.layout().alloc_size(&inner).or_else(|e| self.err(e))?,
                            inner,
                        )
                    }
                    Ty::Struct(..) | Ty::Named(_) => {
                        let Val::Int(field) = index else {
                            return self.err("a struct index must be a constant");
                        };
                        let (field_off, field_ty) = self
                            .layout()
                            .field(&ty, field as u64)
                            .or_else(|e| self.err(e))?;
                        let field_ty = field_ty.clone();
                        offset += field_off as i64;
                        ty = field_ty;
                        continue;
                    }
                    _ => return self.err("getelementptr index into a scalar"),
                }
            };
            first = false;
            ty = next_ty;
            match index {
                Val::Int(bits_value) => {
                    offset = offset.wrapping_add(
                        super::reader::sign_extend(bits_value, bits).wrapping_mul(scale as i64),
                    );
                }
                index => {
                    let reg = body.fresh(Ty::Ptr);
                    insts.push(Inst {
                        def: Some(reg),
                        op: Op::PtrIndex {
                            base: cur,
                            index_ty,
                            index,
                            scale: scale as i64,
                        },
                    });
                    cur = Val::Reg(reg);
                }
            }
        }
        Ok((Op::PtrOff { base: cur, offset }, Ty::Ptr))
    }

    /// `call` after the keyword.
    fn call(&mut self, body: &mut Body) -> Res<(Op, Ty)> {
        let ret_attrs = self.arg_attrs()?;
        let ret = self.parse_type()?;
        let sig = if self.is_punct('(') {
            self.next();
            let mut params = Vec::new();
            let mut variadic = false;
            if !self.eat_punct(')') {
                loop {
                    if *self.peek() == Tok::Ellipsis {
                        self.next();
                        variadic = true;
                        self.expect_punct(')')?;
                        break;
                    }
                    params.push(self.parse_type()?);
                    if self.eat_punct(')') {
                        break;
                    }
                    self.expect_punct(',')?;
                }
            }
            Some(FnSig {
                ret: ret.clone(),
                params,
                variadic,
            })
        } else {
            None
        };
        let callee = if self.eat_word("asm") {
            self.expect_word("sideeffect")?;
            let template = match self.next() {
                Tok::Str(bytes) => bytes,
                other => {
                    return self.err(format!(
                        "expected an asm string, found {}",
                        describe(&other)
                    ))
                }
            };
            self.expect_punct(',')?;
            let constraints = String::from_utf8_lossy(&self.expect_str()?).into_owned();
            Callee::Asm {
                template,
                constraints,
            }
        } else {
            match self.local_val(body, &Ty::Ptr)? {
                Val::Sym(name, 0) => Callee::Direct(name),
                val @ Val::Reg(_) => Callee::Indirect(val),
                _ => return self.err("unsupported call target"),
            }
        };
        self.expect_punct('(')?;
        let mut args = Vec::new();
        if !self.eat_punct(')') {
            loop {
                let ty = self.parse_type()?;
                let attrs = self.arg_attrs()?;
                let val = self.local_val(body, &ty)?;
                args.push((ty, attrs, val));
                if self.eat_punct(')') {
                    break;
                }
                self.expect_punct(',')?;
            }
        }
        Ok((
            Op::Call {
                ret: ret.clone(),
                ret_attrs,
                callee,
                sig,
                args,
            },
            ret,
        ))
    }
}
