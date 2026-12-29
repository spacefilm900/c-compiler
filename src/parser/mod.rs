//! Recursive-descent parser for a C subset.
//!
//! Expression precedence follows the C standard. From loosest to tightest:
//! comma, assignment, `?:`, `||`, `&&`, `|`, `^`, `&`, equality, relational,
//! shifts, additive, multiplicative, then unary and postfix. Assignment and
//! `?:` are right associative. A dangling `else` binds to the nearest `if`.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::diag::{Diagnostic, Warning};
use crate::dialect::Dialect;
use crate::token::{Token, TokenKind};

mod attrs;
mod decl;
mod declarator;
mod expr;
mod ice;
mod record;
pub(crate) mod skipped;
mod specs;
mod stmt;
mod uneval;
use declarator::*;
use expr::*;
use ice::*;
use uneval::*;

pub fn parse(tokens: &[Token], filename: &str) -> Result<TranslationUnit, Diagnostic> {
    parse_dialect(tokens, filename, Dialect::C11)
}

/// Like [`parse`], in the given dialect. The dialect selects the GNU
/// syntax extensions the parser accepts (statement expressions, case
/// ranges, computed `goto` and `&&label`, `?:` with an omitted operand,
/// empty `{}` initializers, zero-length arrays) as well as the constraints
/// checked in folded integer constant expressions.
pub fn parse_dialect(
    tokens: &[Token],
    filename: &str,
    dialect: Dialect,
) -> Result<TranslationUnit, Diagnostic> {
    parse_with(tokens, filename, dialect, false)
}

/// Like [`parse_dialect`]; `gnu89_inline` selects GNU89 `inline`
/// semantics (`-fgnu89-inline`), see [`Parser::mark_inline_definitions`].
pub fn parse_with(
    tokens: &[Token],
    filename: &str,
    dialect: Dialect,
    gnu89_inline: bool,
) -> Result<TranslationUnit, Diagnostic> {
    parse_with_packs(tokens, filename, dialect, gnu89_inline, Vec::new())
}

/// Like [`parse_with`], carrying the `#pragma pack` changes recorded by
/// [`crate::pp::preprocess_tokens_with_packs`].
pub fn parse_with_packs(
    tokens: &[Token],
    filename: &str,
    dialect: Dialect,
    gnu89_inline: bool,
    pack_changes: crate::pp::PackChanges,
) -> Result<TranslationUnit, Diagnostic> {
    Parser {
        gnu89_inline,
        skipped_bodies: HashSet::new(),
        header_defs: Vec::new(),
        tokens,
        dialect,
        index: 0,
        filename,
        tags: Vec::new(),
        param_array_quals_ok: false,
        names: Vec::new(),
        register_names: Vec::new(),
        structs: Vec::new(),
        llvm_names: HashSet::new(),
        next_struct: 0,
        next_enum: 0,
        file_decl_index: 0,
        defining: HashSet::new(),
        shadow_decl: None,
        va_list: None,
        float16: None,
        attr_sink: Vec::new(),
        warnings: Vec::new(),
        fn_attrs: HashMap::new(),
        inline_seen: HashMap::new(),
        fn_labels: HashMap::new(),
        var_attrs: HashMap::new(),
        stmt_expr_depth: 0,
        param_depth: 0,
        vla_next: 0,
        vla_sizes: Vec::new(),
        pack_changes,
    }
    .parse_translation_unit()
}

struct Parser<'a> {
    tokens: &'a [Token],
    /// `-fgnu89-inline`: every function has `gnu_inline` semantics.
    gnu89_inline: bool,
    dialect: Dialect,
    index: usize,
    filename: &'a str,
    /// Tag namespace, innermost scope last. Ordinary identifiers are not here.
    /// Structs, unions, and enums share it (C11 6.2.3).
    tags: Vec<HashMap<String, TagEntry>>,
    /// Set while a parameter's declarator is derived, when its outermost
    /// array derivation may carry qualifiers or `static`.
    param_array_quals_ok: bool,
    /// Ordinary identifiers that change how the next token is parsed: a
    /// typedef name starts a declaration, an enumeration constant is an
    /// integer constant. Innermost scope last.
    names: Vec<HashMap<String, NameBinding>>,
    /// The names in each scope of `names` that were declared `register`
    /// (C11 6.5.3.2p1 forbids taking their address).
    register_names: Vec<HashSet<String>>,
    /// Completed structs and unions, in definition order.
    structs: Vec<StructRef>,
    llvm_names: HashSet<String>,
    next_struct: u32,
    /// Identity of the next GNU forward-declared enumeration.
    next_enum: u32,
    /// Index in [`TranslationUnit::decls`] of the first declaration the
    /// current file-scope declaration produces. A forward enum completed
    /// here records it (see [`EnumRef`]).
    file_decl_index: u32,
    /// Records whose member lists are being parsed. A nested definition of
    /// one of these tags is a redefinition, not a completion.
    defining: HashSet<u32>,
    /// The `[1 x struct __va_list_tag]` type, created the first time
    /// `__builtin_va_list` is named.
    va_list: Option<CType>,
    /// See [`Parser::float16`].
    float16: Option<CType>,
    /// `union tag` seen while an outer `struct tag` (or the reverse) is
    /// visible. A lone `union tag;` hides the outer tag. Using it as a type
    /// in the same declaration is an error.
    shadow_decl: Option<(String, RecordKind)>,
    /// GNU attributes parsed since the enclosing specifier list or
    /// declarator started collecting them.
    attr_sink: Vec<Attr>,
    /// Warnings, such as an unknown attribute.
    warnings: Vec<Warning>,
    fn_attrs: HashMap<String, FnAttrs>,
    /// How each function's file-scope declarations use `inline`, by C name.
    inline_seen: HashMap<String, InlineSeen>,
    /// File-scope function `__asm__` labels, by C name.
    fn_labels: HashMap<String, String>,
    var_attrs: HashMap<String, VarAttrs>,
    /// Statement expressions being parsed, innermost last.
    stmt_expr_depth: usize,
    /// Parameter lists being parsed, so `[*]` can be recognized as
    /// prototype-scope VLA notation (C11 6.7.6.2p4).
    param_depth: usize,
    vla_next: u32,
    vla_sizes: Vec<VlaBound>,
    /// `#pragma pack` changes in this translation unit: `(token index, cap)`.
    pack_changes: crate::pp::PackChanges,
    /// Inline functions of Windows system headers whose bodies were left
    /// out (see [`Parser::skip_inline_asm_body`]).
    skipped_bodies: HashSet<String>,
    /// Functions that those headers define.
    header_defs: Vec<(String, String)>,
}

/// One GNU attribute, `name` or `name(args)` inside `__attribute__((...))`
/// (GCC manual, "Attribute Syntax"). The name has any surrounding `__`
/// removed, so `__packed__` is `packed`.
#[derive(Clone, Debug)]
struct Attr {
    name: String,
    args: Vec<AttrArg>,
    line: usize,
    column: usize,
}

#[derive(Clone, Debug)]
enum AttrArg {
    Ident(String),
    Str(String),
    Expr(Expr),
    /// An argument this compiler does not interpret.
    Other,
}

/// What an attribute does here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AttrClass {
    /// Has a meaning that is implemented, or is a hint that is safe to drop.
    Known,
    /// Would change the meaning of the program and is not implemented.
    Unsupported,
    /// Not an attribute this compiler knows. It is ignored with a warning.
    Unknown,
}

/// Attributes of one member of a struct or union.
#[derive(Clone, Copy, Default)]
struct MemberAttrs {
    align: Option<u32>,
    packed: bool,
}

/// One tag in the shared struct/union/enum namespace.
#[derive(Clone)]
enum TagEntry {
    Record(StructRef),
    /// A completed enumeration and its type: `int`, or, for the GNU
    /// extension that allows enumerators outside `int`, the wider type
    /// chosen in [`Parser::parse_enumerators`].
    Enum(TypeName),
    /// An enumeration without a fixed underlying type whose list is being
    /// read: incomplete until its `}` (C11 6.7.2.2p4).
    EnumOpen,
    /// GNU mode: `enum E` named before any definition of `E` (C11
    /// 6.7.2.3p3 forbids it; GCC and Clang accept it with -std=gnu11, and
    /// QuickJS has `typedef enum OPCodeEnum OPCodeEnum;` ahead of the list).
    /// Until the list is read the type is incomplete (the GCC manual,
    /// "Incomplete `enum` Types"); the definition completes the shared
    /// [`EnumRef`] in place, so earlier uses see the enumerated type.
    EnumForward(EnumRef),
}

/// A name the parser has to know before semantic analysis.
#[derive(Clone)]
enum NameBinding {
    Typedef(CType),
    /// Value and type of an enumeration constant. The type is `int` unless
    /// the GNU extension for enumerators outside `int` applies.
    EnumConst(i128, TypeName),
    /// An ordinary identifier in this scope. It hides an outer typedef or
    /// enumeration constant. The declared type is kept so `sizeof` of an
    /// object can be folded where an integer constant expression is needed
    /// (an array bound, an enumeration value, a bit-field width).
    Ordinary(Option<CType>),
}

impl Parser<'_> {
    /// The names in scope and the dialect, for folding constants.
    fn env(&self) -> Env<'_> {
        Env {
            names: &self.names,
            dialect: self.dialect,
        }
    }

    fn parse_translation_unit(&mut self) -> Result<TranslationUnit, Diagnostic> {
        self.push_tags();
        let mut decls = Vec::new();
        while self.current().kind != TokenKind::Eof {
            self.file_decl_index = u32::try_from(decls.len()).unwrap_or(u32::MAX);
            // TEMPORARY PROBE: removed again before this pull request is ready.
            if std::env::var_os("HCC_PROBE").is_some() {
                let start = self.index;
                match self.parse_external() {
                    Ok(found) => decls.extend(found),
                    Err(err) => {
                        let stop = (self.index.max(start) + 6).min(self.tokens.len());
                        let from = self.index.saturating_sub(14).max(start);
                        let near: Vec<&str> = self.tokens[from..stop]
                            .iter()
                            .map(|t| &*t.spelling)
                            .collect();
                        eprintln!(
                            "PROBE {}:{}: {} || {}",
                            err.filename,
                            err.line,
                            err.message,
                            near.join(" ")
                        );
                        while self.tags.len() > 1 {
                            self.pop_tags();
                        }
                        self.param_depth = 0;
                        self.stmt_expr_depth = 0;
                        self.param_array_quals_ok = false;
                        self.defining.clear();
                        self.shadow_decl = None;
                        self.attr_sink.clear();
                        let mut depth = 0i32;
                        self.index = start;
                        loop {
                            match self.current().kind {
                                TokenKind::Eof => break,
                                TokenKind::LBrace => depth += 1,
                                TokenKind::RBrace => {
                                    depth -= 1;
                                    if depth == 0
                                        && self.lookahead() != TokenKind::Semi
                                        && self.lookahead() != TokenKind::Ident
                                    {
                                        self.index += 1;
                                        break;
                                    }
                                }
                                TokenKind::Semi if depth <= 0 => {
                                    self.index += 1;
                                    break;
                                }
                                _ => {}
                            }
                            self.index += 1;
                        }
                    }
                }
                continue;
            }
            decls.extend(self.parse_external()?);
        }
        self.pop_tags();
        self.check_skipped_bodies()?;
        if crate::target::current().is_windows() {
            skipped::remember(&self.skipped_bodies, std::mem::take(&mut self.header_defs));
        }
        self.mark_inline_definitions();
        Ok(TranslationUnit {
            decls,
            globals: Vec::new(),
            func_decls: Vec::new(),
            strings: Vec::new(),
            structs: std::mem::take(&mut self.structs),
            fn_attrs: std::mem::take(&mut self.fn_attrs),
            var_attrs: std::mem::take(&mut self.var_attrs),
            warnings: std::mem::take(&mut self.warnings),
            vla_sizes: std::mem::take(&mut self.vla_sizes),
            // Atomic qualifiers are only ever created from this keyword.
            uses_atomic: self.tokens.iter().any(|t| t.kind == TokenKind::KwAtomic),
        })
    }

    /// A file-scope declaration or function definition.
    ///
    /// `int f(void);` is a prototype. `int f(void) { ... }` is a definition.
    /// `int g;`, `int *p = &g;`, `int a[3] = {1};`, `extern int g;`, and
    /// `static int g;` are object declarations. A definition cannot share its
    /// declarator list with another declarator. Pointer stars bind to each
    /// declarator, so `int *a, b;` declares one pointer and one `int`.
    fn parse_external(&mut self) -> Result<Vec<TopDecl>, Diagnostic> {
        // Empty declaration at file scope. C11 6.7 does not allow a lone
        // `;` here; Clang and GCC accept it (with -Wextra-semi). SQLite's
        // shell writes `SQLITE_EXTENSION_INIT1;`, which expands to this.
        if self.current().kind == TokenKind::Semi {
            self.bump();
            return Ok(Vec::new());
        }
        if self.current().kind == TokenKind::KwStaticAssert {
            self.parse_static_assert()?;
            return Ok(Vec::new());
        }
        let specs_at = (self.current().line, self.current().column);
        let specs = self.parse_specs(SpecPlace::Declaration)?;
        // C11 6.9p2: no `auto` or `register` in an external declaration.
        if specs.plain_storage {
            let kind = if specs.register { "register" } else { "auto" };
            return Err(self.error_at(
                specs_at.0,
                specs_at.1,
                format!("'{kind}' is not allowed at file scope"),
            ));
        }
        self.apply_shadow(&specs)?;
        if self.current().kind == TokenKind::Semi {
            self.finish_tag_only(&specs)?;
            self.expect_skip(TokenKind::Semi, "';'")?;
            return Ok(Vec::new());
        }
        let base = specs.ty.clone();
        let first = self.parse_named_decl(base.clone())?;
        if specs.storage == Storage::Typedef {
            return self.finish_typedefs(specs, first);
        }
        self.reject_main_func_spec(&specs, &first)?;
        if self.is_function_definition(&first) {
            // C11 6.9.1p2: the function type of a definition comes from its
            // declarator, not from a typedef.
            if !first.own_function {
                return Err(self.error_at(
                    first.line,
                    first.column,
                    "a function definition cannot take its function type from a typedef",
                ));
            }
            if let Some(after) = self.skip_inline_asm_body(&specs) {
                return self.declare_skipped(specs, first, after);
            }
            if crate::target::current().is_windows()
                && crate::target::in_windows_system_header(&self.current().filename)
            {
                self.header_defs
                    .push((first.name.clone(), first.name.clone()));
            }
            let ty = decl_kind_type(&first.kind);
            self.bind_ordinary(&first.name, Some(ty), first.line, first.column)?;
            return Ok(vec![self.finish_definition(specs, first)?]);
        }
        let mut decls = vec![self.finish_file_decl(&specs, first)?];
        while self.match_kind(TokenKind::Comma) {
            let next = self.parse_named_decl(base.clone())?;
            self.reject_main_func_spec(&specs, &next)?;
            if next.is_function() && self.current().kind == TokenKind::LBrace {
                return Err(self.error("a function definition cannot follow another declarator"));
            }
            decls.push(self.finish_file_decl(&specs, next)?);
        }
        self.expect_skip(TokenKind::Semi, "';'")?;
        Ok(decls)
    }

    /// C11 6.7.4p4: in a hosted environment no declaration of `main`, at
    /// file or block scope, has a function specifier.
    fn reject_main_func_spec(&self, specs: &Specs, decl: &NamedDecl) -> Result<(), Diagnostic> {
        match specs.func_spec {
            Some((spec, line, column)) if decl.name == "main" && decl.is_function() => {
                Err(self.error_at(line, column, format!("'main' cannot be declared '{spec}'")))
            }
            _ => Ok(()),
        }
    }

    fn lookup_name(&self, name: &str) -> Option<NameBinding> {
        for scope in self.names.iter().rev() {
            if let Some(found) = scope.get(name) {
                return Some(found.clone());
            }
        }
        None
    }

    fn is_typedef(&self, name: &str) -> bool {
        matches!(self.lookup_name(name), Some(NameBinding::Typedef(_)))
    }

    /// MinGW-w64's `<windows.h>` defines many inline functions for
    /// processor intrinsics with GNU extended assembly, which this compiler
    /// does not support. When an inline function in a Windows system header
    /// has assembly with operands, its body is passed over and only its
    /// declaration is kept. Returns the index after that body.
    fn skip_inline_asm_body(&self, specs: &Specs) -> Option<usize> {
        let open = self.current();
        if !specs.inline_
            || open.kind != TokenKind::LBrace
            || !crate::target::in_windows_system_header(&open.filename)
        {
            return None;
        }
        let mut depth = 0usize;
        let mut extended = false;
        for (offset, token) in self.tokens[self.index..].iter().enumerate() {
            match token.kind {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        return extended.then_some(self.index + offset + 1);
                    }
                }
                TokenKind::Eof => return None,
                _ if !extended && matches!(&*token.spelling, "__asm__" | "__asm" | "asm") => {
                    extended = self.has_asm_operands(self.index + offset + 1);
                }
                _ => {}
            }
        }
        None
    }

    /// Whether the assembly statement whose tokens after the keyword start
    /// at `index` has operands or is `asm goto`.
    fn has_asm_operands(&self, index: usize) -> bool {
        let rest = &self.tokens[index.min(self.tokens.len())..];
        let mut at = 0;
        while let Some(token) = rest.get(at) {
            match token.kind {
                TokenKind::LParen => break,
                TokenKind::KwGoto => return true,
                TokenKind::Semi
                | TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::Eof
                | TokenKind::String => return false,
                _ => at += 1,
            }
        }
        let mut section = 0;
        for token in rest.iter().skip(at + 1) {
            match token.kind {
                TokenKind::Eof | TokenKind::RParen => return false,
                TokenKind::Colon => section += 1,
                _ if section == 1 || section == 2 => return true,
                _ => {}
            }
        }
        false
    }

    /// Keeps the declaration of a function whose body ends before `after`.
    fn declare_skipped(
        &mut self,
        mut specs: Specs,
        decl: NamedDecl,
        after: usize,
    ) -> Result<Vec<TopDecl>, Diagnostic> {
        // Declared as an ordinary external function: C11 6.9p3 requires a
        // definition for a static function that is used.
        specs.storage = Storage::Extern;
        specs.inline_ = false;
        self.skipped_bodies.insert(decl.name.clone());
        let decl = self.finish_file_decl(&specs, decl)?;
        self.index = after;
        Ok(vec![decl])
    }

    /// A program that itself names a function left without its body gets
    /// an error here rather than an unresolved symbol from the linker.
    fn check_skipped_bodies(&self) -> Result<(), Diagnostic> {
        if self.skipped_bodies.is_empty() {
            return Ok(());
        }
        for token in self.tokens {
            if token.kind == TokenKind::Ident
                && self.skipped_bodies.contains(&*token.spelling)
                && !crate::target::in_windows_system_header(&token.filename)
            {
                return Err(Diagnostic::new(
                    &*token.filename,
                    token.line,
                    token.column,
                    format!(
                        "'{}' is defined in a system header with asm operands, which are not \
                         supported",
                        token.spelling
                    ),
                ));
            }
        }
        Ok(())
    }

    /// A function declarator followed by `{`, or by a K&R declaration list
    /// and then `{` (C11 6.9.1).
    fn is_function_definition(&self, decl: &NamedDecl) -> bool {
        if !decl.is_function() {
            return false;
        }
        if self.current().kind == TokenKind::LBrace {
            return true;
        }
        matches!(
            &decl.kind,
            DeclKind::Function {
                prototype: false,
                params,
                ..
            } if !params.is_empty()
        ) && self.starts_declaration()
    }

    fn starts_declaration(&self) -> bool {
        if self.at_type_specifier(self.current()) {
            return true;
        }
        matches!(
            self.current().kind,
            TokenKind::KwStatic
                | TokenKind::KwExtern
                | TokenKind::KwTypedef
                | TokenKind::KwInline
                | TokenKind::KwRegister
                | TokenKind::KwAuto
                | TokenKind::KwNoreturn
                | TokenKind::KwAlignas
                | TokenKind::KwThreadLocal
        ) || self.spec_word(&[
            "__extension__",
            "__inline",
            "__inline__",
            "__attribute__",
            "__attribute",
        ])
    }

    fn at_type_specifier(&self, token: &Token) -> bool {
        is_type_specifier(token.kind)
            || matches!(
                token.kind,
                TokenKind::KwAtomic
                    | TokenKind::KwConst
                    | TokenKind::KwVolatile
                    | TokenKind::KwRestrict
                    | TokenKind::KwStruct
                    | TokenKind::KwUnion
                    | TokenKind::KwEnum
                    | TokenKind::KwBool
                    | TokenKind::KwFloat
                    | TokenKind::KwDouble
            )
            || (token.kind == TokenKind::Ident
                && (self.is_typedef(&token.spelling)
                    || &*token.spelling == "__builtin_va_list"
                    || &*token.spelling == "_Float16"
                    || matches!(&*token.spelling, "__int128" | "__int128_t" | "__uint128_t")))
            || self.is_typeof_word(token)
            || matches!(&*token.spelling, "__restrict" | "__restrict__")
                && token.kind == TokenKind::Ident
    }

    fn current(&self) -> &Token {
        &self.tokens[self.index.min(self.tokens.len().saturating_sub(1))]
    }

    fn lookahead(&self) -> TokenKind {
        self.tokens
            .get(self.index + 1)
            .map(|token| token.kind)
            .unwrap_or(TokenKind::Eof)
    }

    fn advance(&mut self) -> Token {
        let token = self.current().clone();
        self.bump();
        token
    }

    /// Like [`Parser::advance`] without copying the token.
    fn bump(&mut self) {
        if self.current().kind != TokenKind::Eof && self.index + 1 < self.tokens.len() {
            self.index += 1;
        }
    }

    fn match_kind(&mut self, kind: TokenKind) -> bool {
        if self.current().kind == kind {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: TokenKind, what: &str) -> Result<Token, Diagnostic> {
        if self.current().kind != kind {
            return Err(self.error(format!("expected {what}, found {}", found(self.current()))));
        }
        Ok(self.advance())
    }

    /// Like [`Parser::expect`] without copying the token.
    fn expect_skip(&mut self, kind: TokenKind, what: &str) -> Result<(), Diagnostic> {
        if self.current().kind != kind {
            return Err(self.error(format!("expected {what}, found {}", found(self.current()))));
        }
        self.bump();
        Ok(())
    }

    fn error(&self, message: impl Into<String>) -> Diagnostic {
        let token = self.current();
        self.error_at(token.line, token.column, message)
    }

    fn error_at(&self, line: usize, column: usize, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(self.file_at(line, column), line, column, message)
    }

    /// The token that introduced this location. Included files share line
    /// numbers with the main file, so the nearest token at or before the
    /// cursor wins.
    fn file_at(&self, line: usize, column: usize) -> &str {
        let end = (self.index + 1).min(self.tokens.len());
        for token in self.tokens[..end].iter().rev() {
            if token.line == line && token.column == column {
                return &token.filename;
            }
        }
        self.filename
    }
}

/// Encoding prefix of one string-literal token, taken from its spelling.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LitPrefix {
    None,
    U8,
    U,
    UU,
    L,
}

impl LitPrefix {
    fn unit(self) -> usize {
        match self {
            LitPrefix::None | LitPrefix::U8 => 1,
            LitPrefix::U => 2,
            LitPrefix::L => crate::target::current().wchar_bits() as usize / 8,
            LitPrefix::UU => 4,
        }
    }

    fn enc(self) -> StrEnc {
        match self {
            LitPrefix::None | LitPrefix::U8 => StrEnc::Byte,
            LitPrefix::U => StrEnc::Utf16,
            LitPrefix::L => StrEnc::Wchar,
            LitPrefix::UU => StrEnc::Utf32,
        }
    }
}

/// Re-encode `bytes` from `from` into `dest`. A narrower literal is
/// zero-extended one source byte at a time. Same-width pieces are copied.
fn retarget(from: LitPrefix, bytes: &[u8], dest: LitPrefix) -> Vec<u8> {
    if from.unit() == dest.unit() {
        return bytes.to_vec();
    }
    let mut out = Vec::with_capacity(bytes.len().saturating_mul(dest.unit()));
    for byte in bytes {
        out.extend(dest.enc().widen_byte(*byte));
    }
    out
}

/// See [`Parser::note_inline`].
#[derive(Debug, Default)]
struct InlineSeen {
    /// Some file-scope declaration has `inline`.
    inline_: bool,
    /// Some file-scope declaration lacks `inline` or has `extern`.
    external: bool,
    /// The definition is declared `extern inline`.
    extern_inline_def: bool,
    /// The linker names the declarations used.
    symbols: Vec<String>,
    /// The linker name the definition is emitted under, if there is one.
    def_symbol: Option<String>,
    /// The definition itself has `inline`.
    def_inline: bool,
}

struct Specs {
    /// The `inline` function specifier.
    inline_: bool,
    /// The first function specifier (`inline` or `_Noreturn`) and where it
    /// was. C11 6.7.4p2 allows one only in a function's declaration.
    func_spec: Option<(&'static str, usize, usize)>,
    storage: Storage,
    storage_at: Option<(usize, usize)>,
    ty: CType,
    /// Tag to redeclare in the current scope when this specifier is a lone
    /// `struct tag;` and the visible tag belongs to an outer scope.
    forward_tag: Option<String>,
    /// An enum was defined here, so `enum { A };` needs no declarator.
    introduced_tag: bool,
    /// The type specifier was an untagged struct or union definition, so a
    /// member declaration with no declarator is an anonymous member.
    anon_record: bool,
    /// The type specifier was a struct or union definition (`struct S {
    /// ... }`), as opposed to a reference to a record declared elsewhere.
    defined_record: bool,
    /// See [`Parser::shadow_decl`].
    shadow_decl: Option<(String, RecordKind)>,
    line: usize,
    column: usize,
    /// GNU attributes among the specifiers. They apply to every declarator.
    attrs: Vec<Attr>,
    /// Combined `_Alignas` requirement, after dropping a specifier of 0
    /// (C11 6.7.5p6). `None` means no alignment specifier was given.
    alignas: Option<u32>,
    alignas_at: Option<(usize, usize)>,
    /// `_Thread_local` (C11 6.7.1), which may appear with `static` or `extern`.
    thread_local: bool,
    thread_local_at: Option<(usize, usize)>,
    /// `register`, which forbids `_Alignas` (C11 6.7.5p2).
    register: bool,
    /// `auto` or `register` was written. K&R parameter declarations
    /// may use `register` but not `auto` (C11 6.9.1p5).
    plain_storage: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpecPlace {
    Declaration,
    Parameter,
    TypeName,
    Member,
}

#[derive(Default)]
struct SpecFlags {
    storage: Storage,
    storage_at: Option<(usize, usize)>,
    /// `auto` or `register`, which do not change linkage.
    plain_storage: bool,
    void: bool,
    char_: bool,
    short: u8,
    int_: bool,
    long: u8,
    signed: bool,
    unsigned: bool,
    bool_ty: bool,
    /// GNU `__int128` / `__int128_t` / `__uint128_t`.
    int128: bool,
    float_ty: Option<FloatKind>,
    quals: Quals,
    struct_ty: Option<CType>,
    forward_tag: Option<String>,
    /// `enum { ... }` or `enum Tag { ... }` with no declarator is a declaration.
    introduced_tag: bool,
    anon_record: bool,
    defined_record: bool,
    any: bool,
    /// The `inline` function specifier.
    inline_: bool,
    /// See [`Specs::func_spec`].
    func_spec: Option<(&'static str, usize, usize)>,
    /// An enum specifier was read; it is the type specifier (C11 6.7.2p2),
    /// and the enumerated type is compatible with `int` here.
    enum_ty: bool,
    /// The enumerated type when it is not `int` (GNU extension).
    enum_base: Option<TypeName>,
    /// A GNU forward-declared enumeration ([`CType::Enum`]).
    enum_forward: Option<CType>,
    line: usize,
    column: usize,
    /// `_Atomic ( type-name )` (C11 6.7.2.4). The type is already atomic.
    atomic_spec: Option<CType>,
    /// Combined `_Alignas` (0 is dropped).
    alignas: Option<u32>,
    alignas_at: Option<(usize, usize)>,
    thread_local: bool,
    thread_local_at: Option<(usize, usize)>,
    register: bool,
}

impl SpecFlags {
    fn has_scalar(&self) -> bool {
        self.void
            || self.char_
            || self.short != 0
            || self.int_
            || self.long != 0
            || self.signed
            || self.unsigned
            || self.int128
    }

    /// Whether the list already has a type specifier, so a typedef name or
    /// another type word cannot start one.
    fn has_type_specifier(&self) -> bool {
        self.has_tagged_type()
            || self.bool_ty
            || self.float_ty.is_some()
            || self.has_scalar()
            || self.atomic_spec.is_some()
    }

    /// A struct, union, enum, typedef name or other complete type specifier
    /// that no other type word may join.
    fn has_tagged_type(&self) -> bool {
        self.struct_ty.is_some() || self.enum_ty
    }

    fn note_func_spec(&mut self, name: &'static str, token: &Token) {
        if self.func_spec.is_none() {
            self.func_spec = Some((name, token.line, token.column));
        }
    }
}

struct NamedDecl {
    name: String,
    line: usize,
    column: usize,
    kind: DeclKind,
    /// Tags declared in this function's parameter list. Empty for an object.
    /// A definition installs them in the function's block scope; a prototype
    /// drops them when the declarator ends (C11 6.2.1).
    param_tags: Vec<(String, TagEntry)>,
    /// Enumeration constants and parameter names from that same list.
    param_names: Vec<(String, NameBinding)>,
    /// `__asm__("name")`, if the declarator had one.
    symbol: Option<String>,
    /// GNU attributes in and after the declarator.
    attrs: Vec<Attr>,
    /// First VLA id this declarator allocated, if any.
    vla_from: Option<crate::ast::VlaId>,
    /// The declarator's own derivation makes the name a function (C11
    /// 6.9.1p2); false when the function type comes from a typedef.
    own_function: bool,
}

impl NamedDecl {
    fn is_function(&self) -> bool {
        matches!(self.kind, DeclKind::Function { .. })
    }
}

enum DeclKind {
    Object(CType),
    Function {
        ret: CType,
        params: Vec<Param>,
        prototype: bool,
        variadic: bool,
    },
}

enum Layer {
    Object(CType),
    Function {
        ret: CType,
        params: Vec<Param>,
        prototype: bool,
        variadic: bool,
        introduced: HashMap<String, TagEntry>,
        introduced_names: HashMap<String, NameBinding>,
    },
}

enum RawDecl {
    Named(String, usize, usize),
    Abstract(usize, usize),
    Pointer(Quals, Box<RawDecl>),
    Array(Box<RawDecl>, ArrayBound, Option<ArrayParamQuals>),
    Func(Box<RawDecl>, ParsedParams),
}

/// Type qualifiers and `static` inside the brackets of an array declarator
/// (C11 6.7.6.2p1, 6.7.6.3p7), allowed only on the outermost array type of
/// a parameter. The qualifiers go to the pointer the parameter is adjusted
/// to. `static` promises at least that many elements; it does not change
/// the type, so it is checked and then kept only as a fact.
#[derive(Clone, Copy)]
struct ArrayParamQuals {
    quals: Quals,
    line: usize,
    column: usize,
}

/// The size in an array declarator: omitted (`[]`), a star (`[*]`), or
/// an expression that is later folded or treated as a VLA size.
enum ArrayBound {
    Unspecified,
    Star,
    Expr(Expr),
}

struct ParsedParams {
    params: Vec<Param>,
    /// `false` only for an empty `()` list, which is not a prototype.
    prototype: bool,
    variadic: bool,
    /// Tags whose scope is this parameter list.
    introduced: HashMap<String, TagEntry>,
    /// Names (enumeration constants and parameters) from that scope.
    introduced_names: HashMap<String, NameBinding>,
}

/// One step of an `offsetof` member designator after the type name.
enum OffsetStep {
    Member(Token),
    Index(Expr, Token),
}

fn is_type_specifier(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::KwVoid
            | TokenKind::KwChar
            | TokenKind::KwShort
            | TokenKind::KwInt
            | TokenKind::KwLong
            | TokenKind::KwSigned
            | TokenKind::KwUnsigned
            | TokenKind::KwStruct
            | TokenKind::KwUnion
            | TokenKind::KwEnum
            | TokenKind::KwBool
            | TokenKind::KwFloat
            | TokenKind::KwDouble
    )
}

fn found(token: &Token) -> String {
    if token.kind == TokenKind::Eof {
        "end of file".to_string()
    } else {
        format!("'{}'", token.spelling)
    }
}

fn unsupported(kind: TokenKind) -> Option<&'static str> {
    Some(match kind {
        TokenKind::KwComplex | TokenKind::KwImaginary => "complex types are not supported",
        TokenKind::KwNoreturn => "_Noreturn is not supported",
        _ => return None,
    })
}

#[cfg(test)]
mod tests;

impl Parser<'_> {
    /// The `#pragma pack` maximum member alignment in effect at token `index`.
    pub(super) fn pack_at(&self, index: usize) -> Option<u32> {
        self.pack_changes
            .iter()
            .take_while(|(at, _)| *at <= index)
            .last()
            .and_then(|(_, pack)| *pack)
    }
}
