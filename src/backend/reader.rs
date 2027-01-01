//! Read the LLVM IR text hcc writes into BIR.
//!
//! Only the subset `src/irgen` produces is accepted (LLVM Language
//! Reference, "Module Structure", "Global Variables", "Functions",
//! "Type System" and "Constants"). Anything else is an error that names
//! the construct and its line, so an unsupported program fails cleanly and
//! is never compiled wrongly. Function bodies are read by
//! [`super::reader_func`]; this file reads the module level, types,
//! operands and static initializers.

use std::collections::HashMap;

use super::bir::*;
use super::layout::{Layout, DATA_LAYOUT};
use super::lex::{tokenize, Tok, Token};

/// The target triples the back end accepts.
const TRIPLES: [&str; 3] = [
    "x86_64-pc-linux-gnu",
    "x86_64-linux-gnu",
    "x86_64-unknown-linux-gnu",
];

pub(super) struct Reader {
    toks: Vec<Token>,
    pos: usize,
    pub(super) module: Module,
    type_ids: HashMap<String, TypeId>,
}

pub(super) type Res<T> = Result<T, String>;

/// Read a whole module.
pub fn read_module(text: &str) -> Res<Module> {
    let mut reader = Reader {
        toks: tokenize(text)?,
        pos: 0,
        module: Module::default(),
        type_ids: HashMap::new(),
    };
    reader.module_body()?;
    Ok(reader.module)
}

impl Reader {
    pub(super) fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }

    /// The token after the next one.
    fn peek_next(&self) -> &Tok {
        let at = (self.pos + 1).min(self.toks.len() - 1);
        &self.toks[at].tok
    }

    pub(super) fn line(&self) -> usize {
        self.toks[self.pos].line
    }

    pub(super) fn next(&mut self) -> Tok {
        let tok = self.toks[self.pos].tok.clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        tok
    }

    pub(super) fn err<T>(&self, message: impl Into<String>) -> Res<T> {
        Err(format!("line {}: {}", self.line(), message.into()))
    }

    pub(super) fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(), Tok::Word(w) if w == word)
    }

    pub(super) fn eat_word(&mut self, word: &str) -> bool {
        if self.is_word(word) {
            self.next();
            true
        } else {
            false
        }
    }

    pub(super) fn expect_word(&mut self, word: &str) -> Res<()> {
        if self.eat_word(word) {
            Ok(())
        } else {
            self.err(format!(
                "expected '{word}', found {}",
                describe(self.peek())
            ))
        }
    }

    pub(super) fn is_punct(&self, c: char) -> bool {
        *self.peek() == Tok::Punct(c)
    }

    pub(super) fn eat_punct(&mut self, c: char) -> bool {
        if self.is_punct(c) {
            self.next();
            true
        } else {
            false
        }
    }

    pub(super) fn expect_punct(&mut self, c: char) -> Res<()> {
        if self.eat_punct(c) {
            Ok(())
        } else {
            self.err(format!("expected '{c}', found {}", describe(self.peek())))
        }
    }

    pub(super) fn expect_int(&mut self) -> Res<i128> {
        match self.next() {
            Tok::Int(text) => text
                .parse::<i128>()
                .or_else(|_| text.parse::<u128>().map(|v| v as i128))
                .or_else(|_| self.err(format!("integer '{text}' out of range"))),
            other => self.err(format!("expected an integer, found {}", describe(&other))),
        }
    }

    pub(super) fn expect_u64(&mut self) -> Res<u64> {
        let value = self.expect_int()?;
        u64::try_from(value).or_else(|_| self.err("expected a non-negative integer"))
    }

    pub(super) fn expect_str(&mut self) -> Res<Vec<u8>> {
        match self.next() {
            Tok::Str(bytes) => Ok(bytes),
            other => self.err(format!("expected a string, found {}", describe(&other))),
        }
    }

    pub(super) fn expect_global(&mut self) -> Res<String> {
        match self.next() {
            Tok::Global(name) => Ok(name),
            other => self.err(format!(
                "expected a global name, found {}",
                describe(&other)
            )),
        }
    }

    pub(super) fn layout(&self) -> Layout<'_> {
        Layout::new(&self.module.types)
    }

    fn module_body(&mut self) -> Res<()> {
        loop {
            match self.peek().clone() {
                Tok::Eof => return Ok(()),
                Tok::Word(word) if word == "source_filename" => {
                    self.next();
                    self.expect_punct('=')?;
                    let name = self.expect_str()?;
                    self.module.source_filename = Some(String::from_utf8_lossy(&name).into());
                }
                Tok::Word(word) if word == "target" => {
                    self.next();
                    let what = match self.next() {
                        Tok::Word(w) => w,
                        other => return self.err(format!("unexpected {}", describe(&other))),
                    };
                    self.expect_punct('=')?;
                    let value = String::from_utf8_lossy(&self.expect_str()?).into_owned();
                    match what.as_str() {
                        "datalayout" if value == DATA_LAYOUT => {}
                        "triple" if TRIPLES.contains(&value.as_str()) => {}
                        _ => {
                            return self.err(format!(
                                "hcc's own native back-end supports only x86-64 Linux, not target {what} \"{value}\""
                            ))
                        }
                    }
                }
                Tok::Local(name) => {
                    self.next();
                    self.expect_punct('=')?;
                    self.expect_word("type")?;
                    let id = self.type_id(&name);
                    let body = if self.eat_word("opaque") {
                        None
                    } else {
                        match self.parse_type()? {
                            Ty::Struct(fields, packed) => Some((fields, packed)),
                            _ => return self.err("expected a struct type body"),
                        }
                    };
                    self.module.types[id.0 as usize].body = body;
                }
                Tok::Comdat(_) => {
                    return self.err("COMDATs are not supported by hcc's own native back-end");
                }
                Tok::Global(name) => {
                    self.next();
                    self.global(name)?;
                }
                Tok::Word(word) if word == "declare" || word == "define" => {
                    self.next();
                    let func = self.function(word == "define")?;
                    self.module.funcs.push(func);
                }
                Tok::Punct('!') => {
                    // Module-level metadata (such as `!llvm.module.flags = !{!0}`
                    // and `!0 = !{i32 8, !"PIC Level", i32 2}`).
                    self.next();
                    match self.next() {
                        Tok::Word(_) | Tok::Int(_) => {}
                        other => {
                            return self.err(format!("unexpected {} after '!'", describe(&other)))
                        }
                    }
                    self.expect_punct('=')?;
                    self.expect_punct('!')?;
                    self.expect_punct('{')?;
                    let mut depth = 1usize;
                    while depth > 0 {
                        match self.next() {
                            Tok::Punct('{') => depth += 1,
                            Tok::Punct('}') => depth -= 1,
                            Tok::Eof => return self.err("unterminated metadata tuple"),
                            _ => {}
                        }
                    }
                }
                other => {
                    return self.err(format!("unexpected {} at module level", describe(&other)))
                }
            }
        }
    }

    pub(super) fn type_id(&mut self, name: &str) -> TypeId {
        if let Some(id) = self.type_ids.get(name) {
            return *id;
        }
        let id = TypeId(self.module.types.len() as u32);
        self.module.types.push(NamedType {
            name: name.to_string(),
            body: None,
        });
        self.type_ids.insert(name.to_string(), id);
        id
    }

    /// A type (LLVM Language Reference, "Type System").
    pub(super) fn parse_type(&mut self) -> Res<Ty> {
        match self.next() {
            Tok::Word(word) => match word.as_str() {
                "void" => Ok(Ty::Void),
                "ptr" => Ok(Ty::Ptr),
                "float" => Ok(Ty::F32),
                "double" => Ok(Ty::F64),
                "x86_fp80" => Ok(Ty::F80),
                _ => match word
                    .strip_prefix('i')
                    .and_then(|bits| bits.parse::<u32>().ok())
                {
                    Some(bits)
                        if bits == 1
                            || (bits % 8 == 0 && (8..=128).contains(&bits))
                            || bits == 256 =>
                    {
                        Ok(Ty::Int(bits))
                    }
                    _ => self.err(format!(
                        "type '{word}' is not supported by hcc's own native back-end"
                    )),
                },
            },
            Tok::Local(name) => Ok(Ty::Named(self.type_id(&name))),
            Tok::Punct('[') => {
                let len = self.expect_u64()?;
                self.expect_word("x")?;
                let elem = self.parse_type()?;
                self.expect_punct(']')?;
                Ok(Ty::Array(len, Box::new(elem)))
            }
            Tok::Punct('{') => {
                let fields = self.type_list('}')?;
                Ok(Ty::Struct(fields, false))
            }
            Tok::Punct('<') => {
                if self.eat_punct('{') {
                    let fields = self.type_list('}')?;
                    self.expect_punct('>')?;
                    return Ok(Ty::Struct(fields, true));
                }
                let len = self.expect_u64()?;
                self.expect_word("x")?;
                let elem = self.parse_type()?;
                self.expect_punct('>')?;
                if len != 2 || elem != Ty::F32 {
                    return self.err("only the vector type <2 x float> is supported");
                }
                Ok(Ty::Vector(2, Box::new(elem)))
            }
            other => self.err(format!("expected a type, found {}", describe(&other))),
        }
    }

    fn type_list(&mut self, close: char) -> Res<Vec<Ty>> {
        let mut out = Vec::new();
        if self.eat_punct(close) {
            return Ok(out);
        }
        loop {
            out.push(self.parse_type()?);
            if self.eat_punct(close) {
                return Ok(out);
            }
            self.expect_punct(',')?;
        }
    }

    pub(super) fn linkage(&mut self) -> Res<Linkage> {
        let linkage = match self.peek() {
            Tok::Word(w) => match w.as_str() {
                "internal" => Linkage::Internal,
                "private" => Linkage::Private,
                "external" => Linkage::External,
                "weak" => Linkage::Weak,
                "extern_weak" => Linkage::ExternWeak,
                "available_externally" => Linkage::AvailableExternally,
                "linkonce_odr" | "weak_odr" | "common" | "linkonce" | "appending" => {
                    return self.err(format!(
                        "linkage '{w}' is not supported by hcc's own native back-end"
                    ))
                }
                _ => return Ok(Linkage::External),
            },
            _ => return Ok(Linkage::External),
        };
        self.next();
        Ok(linkage)
    }

    pub(super) fn visibility(&mut self) -> Visibility {
        if self.eat_word("hidden") {
            Visibility::Hidden
        } else if self.eat_word("protected") {
            Visibility::Protected
        } else {
            let _ = self.eat_word("default");
            Visibility::Default
        }
    }

    /// `@name = ...` after the name.
    fn global(&mut self, name: String) -> Res<()> {
        self.expect_punct('=')?;
        if name == "llvm.global_ctors" || name == "llvm.global_dtors" || name == "llvm.used" {
            return self.special_global(&name);
        }
        let linkage = self.linkage()?;
        let visibility = self.visibility();
        let mut thread_local = false;
        let mut unnamed_addr = false;
        loop {
            if self.eat_word("thread_local") {
                thread_local = true;
            } else if self.eat_word("unnamed_addr") || self.eat_word("local_unnamed_addr") {
                unnamed_addr = true;
            } else if self.eat_word("dso_local") {
            } else {
                break;
            }
        }
        if self.eat_word("alias") {
            let _ty = self.parse_type()?;
            self.expect_punct(',')?;
            let ty = self.parse_type()?;
            let (target, offset) = match self.parse_value(&ty)? {
                Val::Sym(target, offset) => (target, offset),
                _ => return self.err("an alias must name a global"),
            };
            self.module.aliases.push(Alias {
                name,
                linkage,
                visibility,
                target,
                offset,
            });
            return Ok(());
        }
        let constant = if self.eat_word("constant") {
            true
        } else {
            self.expect_word("global")?;
            false
        };
        let ty = self.parse_type()?;
        let size = self.layout().alloc_size(&ty).or_else(|e| self.err(e))?;
        let declaration = matches!(linkage, Linkage::External | Linkage::ExternWeak)
            && (self.is_punct(',') || self.at_line_end());
        let init = if declaration {
            None
        } else {
            let mut data = Data {
                size,
                bytes: Vec::new(),
                relocs: Vec::new(),
            };
            self.init_into(&ty, &mut data, 0)?;
            let over = data.bytes.len() as u64 > size
                || data
                    .relocs
                    .iter()
                    .any(|r| r.offset + u64::from(r.width) > size);
            if over {
                return self.err(format!(
                    "the initializer of @{name} is larger than its type"
                ));
            }
            Some(data)
        };
        let mut align = self.layout().align(&ty).or_else(|e| self.err(e))?;
        let mut section = None;
        while self.eat_punct(',') {
            if self.eat_word("align") {
                align = self.expect_u64()?;
            } else if self.eat_word("section") {
                section = Some(String::from_utf8_lossy(&self.expect_str()?).into_owned());
            } else {
                return self.err(format!("unexpected {} in a global", describe(self.peek())));
            }
        }
        self.module.globals.push(Global {
            name,
            linkage,
            visibility,
            thread_local,
            constant,
            unnamed_addr,
            align,
            section,
            size,
            init,
        });
        Ok(())
    }

    /// Whether the next token starts a new line (ends a declaration).
    pub(super) fn at_line_end(&self) -> bool {
        self.pos > 0 && self.toks[self.pos].line != self.toks[self.pos - 1].line
            || matches!(self.peek(), Tok::Eof)
    }

    /// `llvm.global_ctors`, `llvm.global_dtors` and `llvm.used`.
    fn special_global(&mut self, name: &str) -> Res<()> {
        self.expect_word("appending")?;
        self.expect_word("global")?;
        let _ty = self.parse_type()?;
        self.expect_punct('[')?;
        let mut items = Vec::new();
        if !self.is_punct(']') {
            loop {
                if name == "llvm.used" {
                    self.expect_word("ptr")?;
                    items.push((0, self.expect_global()?));
                } else {
                    let _ = self.parse_type()?;
                    self.expect_punct('{')?;
                    self.expect_word("i32")?;
                    let priority = self.expect_int()? as i32;
                    self.expect_punct(',')?;
                    self.expect_word("ptr")?;
                    let func = self.expect_global()?;
                    self.expect_punct(',')?;
                    self.expect_word("ptr")?;
                    self.expect_word("null")?;
                    self.expect_punct('}')?;
                    items.push((priority, func));
                }
                if !self.eat_punct(',') {
                    break;
                }
            }
        }
        self.expect_punct(']')?;
        while self.eat_punct(',') {
            if self.eat_word("section") {
                self.expect_str()?;
            } else if self.eat_word("align") {
                self.expect_u64()?;
            } else {
                return self.err(format!("unexpected {}", describe(self.peek())));
            }
        }
        for (priority, func) in items {
            match name {
                "llvm.used" => self.module.used.push(func),
                "llvm.global_ctors" => self.module.ctors.push(Structor { priority, func }),
                _ => self.module.dtors.push(Structor { priority, func }),
            }
        }
        Ok(())
    }

    /// An operand of type `ty` in a function body or an alias.
    pub(super) fn parse_value_with(
        &mut self,
        ty: &Ty,
        local: &mut dyn FnMut(&mut Reader, String) -> Res<Val>,
    ) -> Res<Val> {
        match self.peek().clone() {
            Tok::Local(name) => {
                self.next();
                local(self, name)
            }
            Tok::Global(name) => {
                self.next();
                Ok(Val::Sym(name, 0))
            }
            Tok::Int(text) => {
                self.next();
                match ty {
                    Ty::Int(bits) => Ok(Val::Int(parse_int_bits(&text, *bits)?)),
                    _ => self.err(format!("integer constant for type {ty:?}")),
                }
            }
            Tok::Float(text) => {
                self.next();
                Ok(Val::Float(float_bits(&text, ty).or_else(|e| self.err(e))?))
            }
            Tok::Word(word) => {
                self.next();
                match word.as_str() {
                    "true" => Ok(Val::Int(1)),
                    "false" => Ok(Val::Int(0)),
                    "null" => Ok(Val::Null),
                    "undef" => Ok(Val::Undef),
                    "poison" => Ok(Val::Poison),
                    "zeroinitializer" => Ok(Val::Zero),
                    "getelementptr" => {
                        let (target, offset) = self.const_gep()?;
                        match target {
                            RelocTarget::Sym(name) => Ok(Val::Sym(name, offset)),
                            RelocTarget::Block(..) => self.err("address arithmetic on a label"),
                        }
                    }
                    "blockaddress" => {
                        let (func, label) = self.blockaddress_args()?;
                        Ok(Val::BlockAddr(func, label))
                    }
                    _ => self.err(format!(
                        "operand '{word}' is not supported by hcc's own native back-end"
                    )),
                }
            }
            Tok::Punct('<') => {
                self.next();
                let mut halves = [0u32; 2];
                for (index, half) in halves.iter_mut().enumerate() {
                    if index > 0 {
                        self.expect_punct(',')?;
                    }
                    self.expect_word("float")?;
                    match self.next() {
                        Tok::Float(text) => *half = float_bits(&text, &Ty::F32)? as u32,
                        other => {
                            return self
                                .err(format!("expected a float, found {}", describe(&other)))
                        }
                    }
                }
                self.expect_punct('>')?;
                Ok(Val::FloatPair(halves[0], halves[1]))
            }
            other => self.err(format!("expected an operand, found {}", describe(&other))),
        }
    }

    /// An operand outside a function body (no local names).
    pub(super) fn parse_value(&mut self, ty: &Ty) -> Res<Val> {
        self.parse_value_with(ty, &mut |reader, name| {
            reader.err(format!("local name '%{name}' outside a function"))
        })
    }

    /// `(@func, %label)` after `blockaddress`.
    fn blockaddress_args(&mut self) -> Res<(String, String)> {
        self.expect_punct('(')?;
        let func = self.expect_global()?;
        self.expect_punct(',')?;
        let label = match self.next() {
            Tok::Local(label) => label,
            other => return self.err(format!("expected a label, found {}", describe(&other))),
        };
        self.expect_punct(')')?;
        Ok((func, label))
    }

    /// A constant `getelementptr` after the keyword: `([inbounds] (T, ptr
    /// BASE, indices...)`. Returns the base and the byte offset.
    fn const_gep(&mut self) -> Res<(RelocTarget, i64)> {
        self.eat_word("inbounds");
        self.expect_punct('(')?;
        let elem = self.parse_type()?;
        self.expect_punct(',')?;
        self.expect_word("ptr")?;
        let (base, mut offset) = self.const_address()?;
        let mut indices = Vec::new();
        while self.eat_punct(',') {
            let ty = self.parse_type()?;
            let bits = ty
                .int_bits()
                .map_or_else(|| self.err("bad index type"), Ok)?;
            let value = match self.next() {
                Tok::Int(text) => sign_extend(parse_int_bits(&text, bits)?, bits),
                other => {
                    return self.err(format!(
                        "expected a constant index, found {}",
                        describe(&other)
                    ))
                }
            };
            indices.push(value);
        }
        self.expect_punct(')')?;
        offset += self
            .gep_const_offset(&elem, &indices)
            .or_else(|e| self.err(e))?;
        Ok((base, offset))
    }

    /// The byte offset of constant GEP indices over element type `elem`.
    pub(super) fn gep_const_offset(&self, elem: &Ty, indices: &[i64]) -> Res<i64> {
        let layout = self.layout();
        let mut offset = 0i64;
        let mut cur = elem.clone();
        for (n, &index) in indices.iter().enumerate() {
            if n == 0 {
                offset += index * layout.alloc_size(&cur)? as i64;
                continue;
            }
            cur = match &cur {
                Ty::Array(_, inner) | Ty::Vector(_, inner) => {
                    let inner = (**inner).clone();
                    offset += index * layout.alloc_size(&inner)? as i64;
                    inner
                }
                Ty::Struct(..) | Ty::Named(_) => {
                    let (field_off, field) = layout.field(&cur, index as u64)?;
                    offset += field_off as i64;
                    field.clone()
                }
                _ => return Err("index into a scalar type".to_string()),
            };
        }
        Ok(offset)
    }

    /// A constant address: a global, a constant GEP, or a block address.
    fn const_address(&mut self) -> Res<(RelocTarget, i64)> {
        match self.next() {
            Tok::Global(name) => Ok((RelocTarget::Sym(name), 0)),
            Tok::Word(w) if w == "getelementptr" => self.const_gep(),
            Tok::Word(w) if w == "blockaddress" => {
                let (func, label) = self.blockaddress_args()?;
                Ok((RelocTarget::Block(func, label), 0))
            }
            other => self.err(format!(
                "expected a constant address, found {}",
                describe(&other)
            )),
        }
    }

    /// Write the constant of type `ty` that follows into `data` at `at`.
    fn init_into(&mut self, ty: &Ty, data: &mut Data, at: u64) -> Res<()> {
        let layout_size = |reader: &Reader, ty: &Ty| reader.layout().store_size(ty);
        self.check_constant_type(ty)?;
        match self.peek().clone() {
            Tok::Word(w) if w == "zeroinitializer" || w == "undef" || w == "poison" => {
                self.next();
                Ok(())
            }
            Tok::Word(w) if w == "null" => {
                self.next();
                Ok(())
            }
            Tok::Word(w) if w == "true" || w == "false" => {
                self.next();
                put(data, at, &[u8::from(w == "true")]);
                Ok(())
            }
            Tok::Int(text) => {
                self.next();
                let bits = ty
                    .int_bits()
                    .map_or_else(|| self.err("integer for a non-integer type"), Ok)?;
                let value = parse_int_bits(&text, bits)?;
                let size = layout_size(self, ty).or_else(|e| self.err(e))? as usize;
                put(data, at, &value.to_le_bytes()[..size]);
                Ok(())
            }
            Tok::Float(text) => {
                self.next();
                let bits = float_bits(&text, ty).or_else(|e| self.err(e))?;
                let size = layout_size(self, ty).or_else(|e| self.err(e))? as usize;
                put(data, at, &bits.to_le_bytes()[..size]);
                Ok(())
            }
            Tok::CStr(bytes) => {
                if *ty != Ty::Array(bytes.len() as u64, Box::new(Ty::Int(8))) {
                    return self.err(format!(
                        "a string constant of {} bytes for type {ty:?}",
                        bytes.len()
                    ));
                }
                self.next();
                put(data, at, &bytes);
                Ok(())
            }
            Tok::Global(_) => {
                let (target, addend) = self.const_address()?;
                self.add_reloc(data, at, 8, target, addend);
                Ok(())
            }
            Tok::Word(w) if w == "getelementptr" || w == "blockaddress" => {
                let (target, addend) = self.const_address()?;
                self.add_reloc(data, at, 8, target, addend);
                Ok(())
            }
            Tok::Word(w) if w == "ptrtoint" => {
                self.next();
                self.expect_punct('(')?;
                self.expect_word("ptr")?;
                let (target, addend) = self.const_address()?;
                self.expect_word("to")?;
                let to = self.parse_type()?;
                if to != *ty {
                    return self.err(format!("ptrtoint to {to:?} for type {ty:?}"));
                }
                self.expect_punct(')')?;
                let width = layout_size(self, &to).or_else(|e| self.err(e))? as u8;
                self.add_reloc(data, at, width, target, addend);
                Ok(())
            }
            Tok::Word(w) if w == "inttoptr" => {
                self.next();
                self.expect_punct('(')?;
                let from = self.parse_type()?;
                let bits = from
                    .int_bits()
                    .map_or_else(|| self.err("bad inttoptr"), Ok)?;
                let value = match self.next() {
                    Tok::Int(text) => parse_int_bits(&text, bits)?,
                    other => {
                        return self.err(format!("expected an integer, found {}", describe(&other)))
                    }
                };
                self.expect_word("to")?;
                self.expect_word("ptr")?;
                self.expect_punct(')')?;
                put(data, at, &(value as u64).to_le_bytes());
                Ok(())
            }
            Tok::Punct('[') => {
                self.next();
                let (len, elem) = match ty {
                    Ty::Array(len, elem) => (*len, (**elem).clone()),
                    _ => return self.err("array constant for a non-array type"),
                };
                let step = self.layout().alloc_size(&elem).or_else(|e| self.err(e))?;
                let mut index = 0u64;
                if !self.is_punct(']') {
                    loop {
                        let elem_ty = self.parse_type()?;
                        self.same_type(&elem_ty, &elem)?;
                        if index >= len {
                            return self
                                .err(format!("more than {len} elements in an array constant"));
                        }
                        self.init_into(&elem_ty, data, at + index * step)?;
                        index += 1;
                        if !self.eat_punct(',') {
                            break;
                        }
                    }
                }
                if index != len {
                    return self.err(format!("{index} elements in a constant of {len}"));
                }
                self.expect_punct(']')
            }
            Tok::Punct('{') | Tok::Punct('<') => {
                let packed = self.is_punct('<');
                self.next();
                if packed && !self.eat_punct('{') {
                    // A vector constant: <2 x float> <float a, float b>.
                    for index in 0..2u64 {
                        if index > 0 {
                            self.expect_punct(',')?;
                        }
                        self.expect_word("float")?;
                        self.init_into(&Ty::F32, data, at + index * 4)?;
                    }
                    return self.expect_punct('>');
                }
                let (offsets, _) = self.layout().struct_layout(ty).or_else(|e| self.err(e))?;
                let fields = match self.struct_fields(ty) {
                    Some((fields, is_packed)) if is_packed == packed => fields,
                    _ => return self.err(format!("struct constant for type {ty:?}")),
                };
                let mut index = 0usize;
                if !self.is_punct('}') {
                    loop {
                        let field_ty = self.parse_type()?;
                        let offset = *offsets
                            .get(index)
                            .map_or_else(|| self.err("too many fields"), Ok)?;
                        self.same_type(&field_ty, &fields[index])?;
                        self.init_into(&field_ty, data, at + offset)?;
                        index += 1;
                        if !self.eat_punct(',') {
                            break;
                        }
                    }
                }
                if index != fields.len() {
                    return self.err(format!("{index} fields in a constant of {}", fields.len()));
                }
                self.expect_punct('}')?;
                if packed {
                    self.expect_punct('>')?;
                }
                Ok(())
            }
            other => self.err(format!(
                "constant {} is not supported by hcc's own native back-end",
                describe(&other)
            )),
        }
    }

    /// The constant at the cursor must suit the declared type `ty`, so an
    /// initializer never writes more bytes than its type holds.
    fn check_constant_type(&self, ty: &Ty) -> Res<()> {
        let ok = match self.peek() {
            Tok::Word(w) => match w.as_str() {
                "zeroinitializer" | "undef" | "poison" => true,
                "true" | "false" => *ty == Ty::Int(1),
                "null" | "getelementptr" | "blockaddress" | "inttoptr" => *ty == Ty::Ptr,
                "ptrtoint" => ty.is_int(),
                _ => true,
            },
            Tok::Global(_) => *ty == Ty::Ptr,
            Tok::Int(_) => ty.is_int(),
            Tok::Float(_) => ty.is_float(),
            Tok::Punct('<') if !matches!(self.peek_next(), Tok::Punct('{')) => {
                *ty == Ty::Vector(2, Box::new(Ty::F32))
            }
            _ => true,
        };
        if ok {
            Ok(())
        } else {
            self.err(format!(
                "constant {} for type {ty:?}",
                describe(self.peek())
            ))
        }
    }

    /// An initializer element must have exactly the type its aggregate
    /// declares. Identified (named) struct types are distinct even when
    /// their bodies match, as in LLVM, so types are compared as written.
    fn same_type(&self, found: &Ty, want: &Ty) -> Res<()> {
        if found == want {
            Ok(())
        } else {
            self.err(format!(
                "constant of type {found:?} where {want:?} is declared"
            ))
        }
    }

    /// The fields and packing of a struct type as declared, keeping named
    /// field types named.
    fn struct_fields(&self, ty: &Ty) -> Option<(Vec<Ty>, bool)> {
        match ty {
            Ty::Struct(fields, packed) => Some((fields.clone(), *packed)),
            Ty::Named(id) => self.module.types[id.0 as usize].body.clone(),
            _ => None,
        }
    }

    fn add_reloc(&self, data: &mut Data, at: u64, width: u8, target: RelocTarget, addend: i64) {
        data.relocs.push(Reloc {
            offset: at,
            width,
            target,
            addend,
        });
    }
}

/// Store `bytes` at `at`, growing the stored prefix only as far as needed
/// (zero bytes past the prefix are not stored).
fn put(data: &mut Data, at: u64, bytes: &[u8]) {
    let at = at as usize;
    let end = at + bytes.len();
    if end > data.bytes.len() {
        if bytes.iter().all(|b| *b == 0) {
            if at < data.bytes.len() {
                data.bytes[at..].fill(0);
            }
            return;
        }
        data.bytes.resize(end, 0);
    }
    data.bytes[at..end].copy_from_slice(bytes);
}

/// The low `bits` bits of a decimal integer as written.
pub(super) fn parse_int_bits(text: &str, bits: u32) -> Res<u128> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let magnitude: u128 = digits
        .parse()
        .map_err(|_| format!("integer '{text}' out of range"))?;
    let value = if negative {
        magnitude.wrapping_neg()
    } else {
        magnitude
    };
    // An `i256` constant (hcc uses `i256` only for overflow checks on
    // 128-bit operands) is kept as its low 128 bits, sign-extended.
    let fits = if negative {
        magnitude <= 1u128 << 127
    } else {
        magnitude <= i128::MAX as u128
    };
    if bits > 128 && !fits {
        return Err(format!(
            "i{bits} constant '{text}' is outside the 128-bit range"
        ));
    }
    Ok(mask(value, bits))
}

pub(super) fn mask(value: u128, bits: u32) -> u128 {
    if bits >= 128 {
        value
    } else {
        value & ((1u128 << bits) - 1)
    }
}

pub(super) fn sign_extend(value: u128, bits: u32) -> i64 {
    let shift = 128 - bits;
    (((value << shift) as i128) >> shift) as i64
}

/// The bits of a floating constant in `ty`'s format (LLVM Language
/// Reference, "Simple Constants"): a decimal, `0x` followed by the 16 hex
/// digits of a `double` (also used for `float`, whose value must then be
/// exact), or `0xK` followed by 20 hex digits of an `x86_fp80`.
pub(super) fn float_bits(text: &str, ty: &Ty) -> Res<u128> {
    if let Some(hex) = text.strip_prefix("0xK") {
        if *ty != Ty::F80 || hex.len() != 20 {
            return Err(format!("bad x86_fp80 constant '{text}'"));
        }
        return u128::from_str_radix(hex, 16).map_err(|_| format!("bad constant '{text}'"));
    }
    let value = if let Some(hex) = text.strip_prefix("0x") {
        let bits = u64::from_str_radix(hex, 16).map_err(|_| format!("bad constant '{text}'"))?;
        f64::from_bits(bits)
    } else {
        text.parse::<f64>()
            .map_err(|_| format!("bad floating constant '{text}'"))?
    };
    match ty {
        Ty::F64 => Ok(u128::from(value.to_bits())),
        Ty::F32 => Ok(u128::from((value as f32).to_bits())),
        Ty::F80 => Ok(f64_to_f80_bits(value)),
        _ => Err(format!(
            "floating constant '{text}' for a non-floating type"
        )),
    }
}

/// The x87 extended pattern of a `double` value (exact: every `double` is
/// representable).
fn f64_to_f80_bits(value: f64) -> u128 {
    let bits = value.to_bits();
    let sign = (bits >> 63) as u128;
    let exp = ((bits >> 52) & 0x7ff) as i64;
    let frac = bits & ((1u64 << 52) - 1);
    let (e80, mant) = if exp == 0 && frac == 0 {
        (0u128, 0u128)
    } else if exp == 0x7ff {
        (0x7fff, (1u128 << 63) | (u128::from(frac) << 11))
    } else if exp == 0 {
        // Subnormal double: normalise.
        let shift = frac.leading_zeros() - 11;
        let mant = u128::from(frac << shift) << 11;
        (
            (1 - 1023 + 16383 - i64::from(shift)) as u128,
            mant | (1u128 << 63),
        )
    } else {
        (
            (exp - 1023 + 16383) as u128,
            (1u128 << 63) | (u128::from(frac) << 11),
        )
    };
    (sign << 79) | (e80 << 64) | (mant & ((1u128 << 64) - 1))
}

pub(super) fn describe(tok: &Tok) -> String {
    match tok {
        Tok::Local(n) => format!("'%{n}'"),
        Tok::Global(n) => format!("'@{n}'"),
        Tok::Comdat(n) => format!("'${n}'"),
        Tok::AttrGroup(n) => format!("'#{n}'"),
        Tok::LabelDef(n) => format!("label '{n}:'"),
        Tok::Int(t) | Tok::Float(t) | Tok::Word(t) => format!("'{t}'"),
        Tok::Str(_) => "a string".to_string(),
        Tok::CStr(_) => "a byte string".to_string(),
        Tok::Punct(c) => format!("'{c}'"),
        Tok::Ellipsis => "'...'".to_string(),
        Tok::Eof => "the end of the file".to_string(),
    }
}
