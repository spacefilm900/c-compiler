//! C11 preprocessor (translation phases 1–4).
//!
//! Phase 1 replaces trigraph sequences (C11 5.2.1.1) when they are enabled:
//! in strict C11 always, in GNU mode only with `-trigraphs` (GCC manual,
//! "Initial processing"). Phase 2 deletes each backslash that is immediately followed by a new-line.
//! Phase 3 splits the result into preprocessing tokens and replaces each
//! comment with one space. Phase 4 runs directives and expands macros
//! (C11 6.10). `#include` pulls another file through the same phases.
//!
//! A macro name is not expanded again while its own replacement list is being
//! rescanned (C11 6.10.3.4). Each token carries that set of blocked names.
//! Argument prescan expands arguments that are not operands of `#` or `##`
//! before they are substituted; the rescan then sees the replacement spliced
//! back into the rest of the file, so a macro can take arguments from tokens
//! that follow the invocation.

use std::collections::{HashMap, HashSet};

use crate::fxhash::{FxHashMap, FxHashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::ast::{sign_extend, TypeName};
use crate::diag::Diagnostic;
use crate::target::{LongDouble, Target};
use crate::token::{Token, TokenKind};

mod clock;
mod directive;
mod expand;
mod ifexpr;
mod predefined;
mod scan;
use clock::*;
use directive::*;
use expand::*;
use ifexpr::*;
pub use predefined::*;
use scan::*;

const MAX_EXPANSIONS: u32 = 100_000;
/// The Windows SDK's <windows.h> alone comes close to or passes that.
const MAX_EXPANSIONS_WINDOWS: u32 = 5_000_000;
const DEFAULT_INCLUDE_DEPTH: usize = 200;

/// One `-D` or `-U` from the command line, in the order they appeared.
#[derive(Debug, Clone)]
pub enum CliMacro {
    /// `-D NAME` defines `NAME` as `1`. `-D NAME=` defines it as empty.
    /// `-D NAME=tokens` uses `tokens` as the replacement list. A `name`
    /// written `NAME(PARAM, ...)` defines a function-like macro, as GCC's
    /// `-D 'NAME(args...)=definition'` does (GCC manual, "Preprocessor
    /// Options").
    Define {
        name: String,
        replacement: Option<String>,
    },
    Undef(String),
}

/// Search paths and command-line macros for one translation unit.
#[derive(Debug, Clone)]
pub struct PpOptions {
    /// `-I` directories, quote includes after the including file's directory,
    /// and angle includes before the system directories.
    pub include_dirs: Vec<PathBuf>,
    /// Directories for `#include <...>`, after every `-I` directory.
    pub system_dirs: Vec<PathBuf>,
    pub definitions: Vec<CliMacro>,
    /// Nested `#include` limit. The main file is depth 0.
    pub max_include_depth: usize,
    /// The machine being compiled for. It selects the predefined macros,
    /// and [`crate::compile_dialect`] passes it on to the rest of the
    /// frontend.
    pub target: Target,
    /// `-fgnu89-inline`: GNU89 `inline` semantics (GCC manual, "Options
    /// Controlling C Dialect"). The preprocessor defines
    /// `__GNUC_GNU_INLINE__` instead of `__GNUC_STDC_INLINE__`, and
    /// [`crate::compile_dialect`] tells the parser.
    pub gnu89_inline: bool,
    /// `-std=gnu11`. `__STRICT_ANSI__` is defined only for strict ISO C
    /// (GCC manual, "Common Predefined Macros": defined "if -ansi or a
    /// -std option specifying strict conformance is given"); C libraries
    /// use it to hide their POSIX and BSD declarations, such as glibc's
    /// `fileno`. [`crate::compile_dialect`] sets it from the dialect.
    pub gnu: bool,
    /// `-trigraphs`: replace trigraphs in GNU mode too. Strict C11 always
    /// replaces them (C11 5.2.1.1); GNU mode ignores them by default, as
    /// GCC does (GCC manual, "Initial processing").
    pub trigraphs: bool,
    /// `-fsigned-char` (`Some(true)`), `-funsigned-char` (`Some(false)`),
    /// or the target's ABI default (`None`).
    pub char_signed: Option<bool>,
}

impl PpOptions {
    /// Whether translation phase 1 replaces trigraph sequences.
    pub fn trigraphs_enabled(&self) -> bool {
        self.trigraphs || !self.gnu
    }
}

impl Default for PpOptions {
    fn default() -> Self {
        Self {
            include_dirs: Vec::new(),
            system_dirs: default_system_dirs(),
            definitions: Vec::new(),
            max_include_depth: DEFAULT_INCLUDE_DEPTH,
            target: Target::build_default(),
            gnu89_inline: false,
            gnu: false,
            trigraphs: false,
            char_signed: None,
        }
    }
}

/// Preprocess `source` and return the text of the remaining tokens.
///
/// Spacing is only required to keep tokens from gluing back together. It does
/// not match any other preprocessor byte for byte.
pub fn preprocess(source: &str, filename: &str, options: &PpOptions) -> Result<String, Diagnostic> {
    // Formatting lexes pairs of tokens again to see whether they glue, so
    // the spelling table is emptied only after it.
    let _spellings = Spellings::scope();
    let tokens = run(source, filename, options)?;
    Ok(format_tokens(&tokens))
}

thread_local! {
    /// Whether the preprocessor is reading assembly (`.S`) on this thread.
    static ASSEMBLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn assembly_mode() -> bool {
    ASSEMBLY.with(std::cell::Cell::get)
}

/// Whether `$` is an identifier character while preprocessing. In an
/// assembly source (`.S`) it stays separate, because it starts an x86
/// immediate operand such as `$SCALE`.
fn dollar_in_identifiers(byte: u8) -> bool {
    crate::target::dollar_in_identifiers(byte) && !assembly_mode()
}

/// Preprocess an assembly source (`.S`). A `#` line that names no
/// directive is kept as text, since `#` starts an assembler comment, and
/// a quote with no closing quote on its line is kept as a character.
pub(crate) fn preprocess_assembly(
    source: &str,
    filename: &str,
    options: &PpOptions,
) -> Result<String, Diagnostic> {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ASSEMBLY.with(|mode| mode.set(false));
        }
    }
    ASSEMBLY.with(|mode| mode.set(true));
    let _reset = Reset;
    preprocess(source, filename, options)
}

/// Like [`preprocess_dump_macros`], but in assembly mode (for `.S` and
/// `-x assembler-with-cpp`), so `#` comments and unmatched apostrophes do
/// not fail lexing.
pub(crate) fn preprocess_dump_macros_assembly(
    source: &str,
    filename: &str,
    options: &PpOptions,
) -> Result<String, Diagnostic> {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ASSEMBLY.with(|mode| mode.set(false));
        }
    }
    ASSEMBLY.with(|mode| mode.set(true));
    let _reset = Reset;
    preprocess_dump_macros(source, filename, options)
}

/// Preprocess `source` and return `#define` lines for all macros defined at
/// the end of preprocessing (sorted by name), as `-E -dM` outputs.
pub fn preprocess_dump_macros(
    source: &str,
    filename: &str,
    options: &PpOptions,
) -> Result<String, Diagnostic> {
    let _spellings = Spellings::scope();
    crate::target::set(options.target);
    crate::target::set_char_signed(options.char_signed);
    crate::target::forget_system_headers();
    let mut processor = Processor::new(options)?;
    processor.push_main(filename);
    let source = processor.phase_one(source);
    processor.tokens = crate::timing::lexing(|| lex_source(&source, filename, 0))?;
    let _ = processor.expand_all(false)?;
    let mut entries: Vec<(&str, &Macro)> = processor
        .macros
        .iter()
        .filter_map(|(name, entry)| match entry {
            MacroEntry::Defined(mac) => Some((name.as_str(), mac.as_ref())),
            MacroEntry::Undefined => None,
        })
        .collect();
    entries.sort_unstable_by_key(|(name, _)| *name);
    let mut out = String::new();
    for (name, mac) in entries {
        out.push_str("#define ");
        out.push_str(name);
        if let Some(params) = &mac.params {
            out.push('(');
            for (i, param) in params.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(param);
            }
            if mac.variadic {
                if !params.is_empty() {
                    out.push(',');
                }
                out.push_str("...");
            }
            out.push(')');
        }
        if !mac.body.is_empty() {
            out.push(' ');
            for (i, tok) in mac.body.iter().enumerate() {
                if i > 0 && tok.leading_space {
                    out.push(' ');
                }
                out.push_str(&tok.spelling);
            }
        }
        out.push('\n');
    }
    Ok(out)
}

/// Preprocess `source` into the tokens the parser already accepts.
pub fn preprocess_tokens(
    source: &str,
    filename: &str,
    options: &PpOptions,
) -> Result<Vec<Token>, Diagnostic> {
    preprocess_tokens_with_packs(source, filename, options).map(|(tokens, _)| tokens)
}

/// `#pragma pack` changes in a translation unit: `(token_index, max_member_alignment)`.
pub type PackChanges = Vec<(usize, Option<u32>)>;

/// Preprocess `source` into parser tokens together with its `#pragma pack`
/// changes as `(token_index, max_member_alignment)` pairs.
pub fn preprocess_tokens_with_packs(
    source: &str,
    filename: &str,
    options: &PpOptions,
) -> Result<(Vec<Token>, PackChanges), Diagnostic> {
    let pp_tokens = run(source, filename, options)?;
    let mut out = Vec::new();
    let mut eof_file: Rc<str> = Rc::from(filename);
    let mut eof_line = 1usize;
    let mut eof_col = 1usize;
    let mut packs = Vec::new();
    for tok in &pp_tokens {
        if tok.kind == PpKind::PackMark {
            packs.push((out.len(), tok.spelling.parse::<u32>().ok()));
            continue;
        }
        if tok.kind == PpKind::Newline || tok.kind == PpKind::Placemarker {
            eof_file = tok.display.clone();
            eof_line = tok.line;
            eof_col = tok.column;
            continue;
        }
        eof_file = tok.display.clone();
        eof_line = tok.line;
        eof_col = tok.column;
        out.push(convert_token(tok)?);
    }
    out.push(Token {
        kind: TokenKind::Eof,
        spelling: Rc::from(""),
        line: eof_line,
        column: eof_col,
        filename: eof_file,
        from_system_header: false,
        value: None,
        float_hi: 0,
        int_ty: None,
        float_kind: None,
        bytes: None,
    });
    Ok((out, packs))
}

fn run(source: &str, filename: &str, options: &PpOptions) -> Result<Vec<PpToken>, Diagnostic> {
    let _spellings = Spellings::scope();
    crate::target::set(options.target);
    crate::target::set_char_signed(options.char_signed);
    crate::target::forget_system_headers();
    let mut processor = Processor::new(options)?;
    processor.push_main(filename);
    let source = processor.phase_one(source);
    processor.tokens = crate::timing::lexing(|| lex_source(&source, filename, 0))?;
    processor.expand_all(false)
}

fn format_tokens(tokens: &[PpToken]) -> String {
    let mut out = String::new();
    let mut at_bol = true;
    let mut previous: Rc<str> = Rc::from("");
    for tok in tokens {
        if tok.kind == PpKind::Newline {
            out.push('\n');
            at_bol = true;
            previous = Rc::from("");
            continue;
        }
        if tok.kind == PpKind::Placemarker {
            continue;
        }
        if tok.kind == PpKind::PackMark {
            if !at_bol {
                out.push('\n');
            }
            out.push_str("#pragma pack(");
            out.push_str(&tok.spelling);
            out.push_str(")\n");
            at_bol = true;
            previous = Rc::from("");
            continue;
        }
        if !at_bol && (tok.leading_space || tokens_glue(&previous, &tok.spelling)) {
            out.push(' ');
        }
        out.push_str(&tok.spelling);
        previous = tok.spelling.clone();
        at_bol = false;
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn tokens_glue(previous: &str, next: &str) -> bool {
    if previous.is_empty() || next.is_empty() {
        return false;
    }
    // `..` is still two tokens, but three dots become `...`. `??` is the
    // start of a trigraph when the output is preprocessed again.
    if (previous == "." && next == ".") || (previous == "?" && next == "?") {
        return true;
    }
    let joined = format!("{previous}{next}");
    match lex_source(&joined, "<glue>", 0) {
        Ok(tokens) => {
            let kept: Vec<_> = tokens
                .iter()
                .filter(|tok| tok.kind != PpKind::Newline)
                .collect();
            !(kept.len() == 2 && &*kept[0].spelling == previous && &*kept[1].spelling == next)
        }
        Err(_) => true,
    }
}

fn convert_token(tok: &PpToken) -> Result<Token, Diagnostic> {
    if &*tok.spelling == "#" || &*tok.spelling == "##" {
        return Err(error_at(tok, "stray '#' in program"));
    }
    let digraph = match &*tok.spelling {
        "<:" => Some("["),
        ":>" => Some("]"),
        "<%" => Some("{"),
        "%>" => Some("}"),
        _ => None,
    };
    let spelling = digraph.unwrap_or(&tok.spelling);
    // Identifiers, keywords, and punctuators are most tokens; they need no
    // value, so the full lexer is skipped for them.
    if matches!(tok.kind, PpKind::Ident | PpKind::Punct) {
        if let Some(kind) = crate::timing::lexing(|| crate::lexer::simple_kind(spelling)) {
            return Ok(Token {
                kind,
                // The parser's token shares the preprocessor's spelling.
                spelling: match digraph {
                    Some(text) => Rc::from(text),
                    None => Rc::clone(&tok.spelling),
                },
                line: tok.line,
                column: tok.column,
                filename: Rc::clone(&tok.display),
                from_system_header: tok.from_system_header,
                value: None,
                float_hi: 0,
                int_ty: None,
                float_kind: None,
                bytes: None,
            });
        }
    }
    match crate::timing::lexing(|| crate::lexer::lex_shared(spelling, &tok.display)) {
        Ok(mut tokens) => {
            tokens.pop();
            if tokens.len() != 1 {
                return Err(error_at(
                    tok,
                    format!("invalid preprocessing token '{}'", tok.spelling),
                ));
            }
            let mut converted = tokens.remove(0);
            converted.line = tok.line;
            converted.column = tok.column;
            converted.filename = Rc::clone(&tok.display);
            converted.from_system_header = tok.from_system_header;
            if digraph.is_none() {
                // Keep the lexer's value and type, and share the spelling.
                converted.spelling = Rc::clone(&tok.spelling);
            }
            Ok(converted)
        }
        Err(mut err) => {
            err.filename = tok.display.to_string();
            err.line = tok.line;
            err.column = tok.column;
            Err(err)
        }
    }
}

fn error_at(tok: &PpToken, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(&*tok.display, tok.line, tok.column, message)
}

/// Macro names blocked from expanding on a token. The names are shared
/// `Rc<str>`s, so copying a set does not copy the strings.
type Hide = Rc<FxHashSet<Rc<str>>>;

thread_local! {
    /// The one empty hide set. Most tokens carry an empty set, so they all
    /// share this instead of allocating a new `Rc` each. Sets are never
    /// changed in place (`hide_with` and `hide_union` build new ones), so
    /// sharing is safe.
    static EMPTY_HIDE: Hide = Rc::new(FxHashSet::default());
}

fn hide_empty() -> Hide {
    EMPTY_HIDE.with(Rc::clone)
}

fn hide_with(hide: &Hide, name: &Rc<str>) -> Hide {
    if hide.contains(name) {
        return Rc::clone(hide);
    }
    let mut set = (**hide).clone();
    set.insert(Rc::clone(name));
    Rc::new(set)
}

/// The names in both hide sets.
fn hide_intersection(left: &Hide, right: &Hide) -> Hide {
    if Rc::ptr_eq(left, right) || left.is_empty() {
        return Rc::clone(left);
    }
    if right.is_empty() {
        return Rc::clone(right);
    }
    if left.iter().all(|name| right.contains(name)) {
        return Rc::clone(left);
    }
    Rc::new(
        left.iter()
            .filter(|name| right.contains(*name))
            .cloned()
            .collect(),
    )
}

fn hide_union(left: &Hide, right: &Hide) -> Hide {
    if left.is_empty() {
        return Rc::clone(right);
    }
    if right.is_empty() {
        return Rc::clone(left);
    }
    let mut set = (**left).clone();
    set.extend(right.iter().cloned());
    Rc::new(set)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PpKind {
    Ident,
    Number,
    String,
    Char,
    Punct,
    Other,
    Newline,
    Placemarker,
    /// A `#pragma pack` change, placed where it takes effect. The
    /// spelling is the new maximum member alignment, or empty for none.
    /// It is emitted as `#pragma pack(...)` in `-E` output and collected
    /// into pack-change entries for the parser.
    PackMark,
}

#[derive(Clone)]
struct PpToken {
    kind: PpKind,
    /// Shared, so copying a token (macro bodies, arguments, rescans) is a
    /// reference-count bump rather than a string allocation. Identical
    /// spellings from the scanner share one allocation (see `Spellings`).
    spelling: Rc<str>,
    display: Rc<str>,
    file_id: u32,
    line: usize,
    column: usize,
    leading_space: bool,
    from_system_header: bool,
    hide: Hide,
}

impl PpToken {
    fn is_lparen(&self) -> bool {
        self.kind == PpKind::Punct && &*self.spelling == "("
    }

    fn is_rparen(&self) -> bool {
        self.kind == PpKind::Punct && &*self.spelling == ")"
    }

    fn is_comma(&self) -> bool {
        self.kind == PpKind::Punct && &*self.spelling == ","
    }

    fn is_hash(&self) -> bool {
        self.kind == PpKind::Punct && &*self.spelling == "#"
    }
}

#[derive(Clone)]
struct Macro {
    /// Shared with every hide set the macro is painted into.
    name: Rc<str>,
    /// `None` is object-like. `Some` is function-like, possibly with no
    /// parameters. `__VA_ARGS__` is not stored here.
    params: Option<Vec<String>>,
    variadic: bool,
    body: Vec<PpToken>,
}

#[derive(Clone)]
enum MacroEntry {
    Defined(Rc<Macro>),
    Undefined,
}

struct FileInfo {
    real_path: PathBuf,
    canonical: PathBuf,
    depth: usize,
    /// Directory the file was found in, for `#include_next`. None for the
    /// main source file.
    found_dir: Option<PathBuf>,
    /// A system header: found in a system directory, or found next to the
    /// system header that included it with `#include "..."`.
    system: bool,
}

struct Cond {
    active: bool,
    seen_true: bool,
    /// C11 6.10.1 allows one `#else`, and no `#elif` after it.
    else_seen: bool,
    display: Rc<str>,
    line: usize,
    column: usize,
}

struct Part {
    /// The comma that opened this part. The first part has none.
    comma: Option<PpToken>,
    tokens: Vec<PpToken>,
}

struct Collected {
    positional: Vec<Vec<PpToken>>,
    va: Vec<PpToken>,
    /// `F(1)` for `#define F(a, ...)` omits the variable arguments. `F(1,)`
    /// provides an empty one. Clang deletes a comma before `## __VA_ARGS__`
    /// only when the arguments were omitted.
    va_omitted: bool,
}

enum Found {
    No,
    Special,
    Macro(Rc<Macro>),
}

enum Clause {
    Elif,
    Else,
    Endif,
}

struct Processor {
    tokens: Vec<PpToken>,
    index: usize,
    macros: FxHashMap<String, MacroEntry>,
    files: Vec<FileInfo>,
    once: HashSet<PathBuf>,
    /// `#pragma pack`: the current maximum member alignment, if any.
    pack: Option<u32>,
    /// Saved `(optional identifier, alignment)` entries for `#pragma pack(push...)`.
    pack_stack: Vec<(Option<String>, Option<u32>)>,
    /// `#pragma pack` changes not yet placed in the output.
    pack_marks: Vec<PpToken>,
    cond: Vec<Cond>,
    expansions: u32,
    max_expansions: u32,
    /// Free slots `splice` last put in front of the cursor when it rebuilt
    /// the token vector.
    headroom: usize,
    include_dirs: Vec<PathBuf>,
    system_dirs: Vec<PathBuf>,
    max_depth: usize,
    /// Expanding an `#if` line: the operand of a `defined` that a macro
    /// produced is kept as written (see `expand_all`).
    in_if: bool,
    /// Translation phase 1 replaces trigraphs (see [`PpOptions::trigraphs`]).
    trigraphs: bool,
}

impl Processor {
    fn new(options: &PpOptions) -> Result<Self, Diagnostic> {
        let mut processor = Self {
            tokens: Vec::new(),
            index: 0,
            macros: FxHashMap::default(),
            files: Vec::new(),
            once: HashSet::new(),
            pack: None,
            pack_stack: Vec::new(),
            pack_marks: Vec::new(),
            cond: Vec::new(),
            expansions: 0,
            max_expansions: if options.target.is_windows() {
                MAX_EXPANSIONS_WINDOWS
            } else {
                MAX_EXPANSIONS
            },
            headroom: 0,
            include_dirs: options.include_dirs.clone(),
            system_dirs: options.system_dirs.clone(),
            max_depth: options.max_include_depth,
            in_if: false,
            trigraphs: options.trigraphs_enabled(),
        };
        processor.install_builtins()?;
        if options.target.is_msvc() {
            // Microsoft's compiler defines __STDC__ only with /Za, and the
            // UCRT hides its POSIX names (read, unlink, O_RDONLY) when it
            // is defined. Clang for MSVC leaves it undefined too.
            processor.apply_cli(&CliMacro::Undef("__STDC__".to_string()))?;
        }
        // Reserved __-prefixed atomic builtins (__sync_* and __atomic_*) and
        // memory-order constants (__ATOMIC_*) are available in both strict ISO
        // C and GNU dialects, on every target, as with GCC and Clang.
        for (name, body) in MINGW_SYNC_MACROS {
            processor.apply_cli(&CliMacro::Define {
                name: name.to_string(),
                replacement: Some(body.to_string()),
            })?;
        }
        if options.gnu {
            processor.apply_cli(&CliMacro::Undef("__STRICT_ANSI__".to_string()))?;
        }
        if options.gnu89_inline {
            processor.apply_cli(&CliMacro::Undef("__GNUC_STDC_INLINE__".to_string()))?;
            processor.apply_cli(&CliMacro::Define {
                name: "__GNUC_GNU_INLINE__".to_string(),
                replacement: None,
            })?;
        }
        for definition in &options.definitions {
            processor.apply_cli(definition)?;
        }
        Ok(processor)
    }

    fn install_builtins(&mut self) -> Result<(), Diagnostic> {
        const BUILTINS: &[(&str, &str)] = &[
            ("__STDC__", "1"),
            ("__STDC_HOSTED__", "1"),
            ("__STDC_VERSION__", "201112L"),
            ("__STDC_UTF_16__", "1"),
            ("__STDC_UTF_32__", "1"),
            // C11 6.10.8.3: features this implementation does not provide.
            ("__STDC_NO_COMPLEX__", "1"),
            ("__STRICT_ANSI__", "1"),
            ("__CHAR_BIT__", "8"),
            ("__SIZEOF_SHORT__", "2"),
            ("__SIZEOF_INT__", "4"),
            ("__SIZEOF_LONG_LONG__", "8"),
            ("__SIZEOF_POINTER__", "8"),
            ("__SIZEOF_SIZE_T__", "8"),
            ("__SIZEOF_PTRDIFF_T__", "8"),
            ("__SIZEOF_FLOAT__", "4"),
            ("__SIZEOF_DOUBLE__", "8"),
            ("__POINTER_WIDTH__", "64"),
            ("__INT_WIDTH__", "32"),
            ("__LONG_LONG_WIDTH__", "64"),
            ("__SCHAR_MAX__", "127"),
            ("__SHRT_MAX__", "32767"),
            ("__INT_MAX__", "2147483647"),
            ("__LONG_LONG_MAX__", "9223372036854775807LL"),
            ("__ORDER_LITTLE_ENDIAN__", "1234"),
            ("__ORDER_BIG_ENDIAN__", "4321"),
            ("__ORDER_PDP_ENDIAN__", "3412"),
            ("__BYTE_ORDER__", "__ORDER_LITTLE_ENDIAN__"),
        ];
        let target = target_macros(crate::target::current());
        let (date, time) = translation_date_time(&command_token())?;
        let clock = [("__DATE__", date.as_str()), ("__TIME__", time.as_str())];
        for (name, body) in BUILTINS.iter().chain(target.iter()).chain(clock.iter()) {
            // A function-like builtin is written `NAME(PARAM, ...)`.
            let (name, params) = split_function_like(name);
            let mac = self.macro_from_parts(name, params, false, body_tokens(body)?, None)?;
            self.macros
                .insert(mac.name.to_string(), MacroEntry::Defined(Rc::new(mac)));
        }
        Ok(())
    }

    fn apply_cli(&mut self, definition: &CliMacro) -> Result<(), Diagnostic> {
        let at = command_token();
        match definition {
            CliMacro::Undef(name) => {
                self.macros.insert(name.clone(), MacroEntry::Undefined);
                Ok(())
            }
            CliMacro::Define {
                name: spelling,
                replacement,
            } => {
                let (name, params) = split_function_like(spelling);
                let params_ok = params
                    .as_ref()
                    .is_none_or(|list| list.iter().all(|param| is_ident_text(param)));
                if !is_ident_text(name) || name == "defined" || !params_ok {
                    return Err(error_at(&at, format!("invalid macro name '{spelling}'")));
                }
                let body = match replacement {
                    None => body_tokens("1")?,
                    Some(text) => body_tokens(text)?,
                };
                let mac = self.macro_from_parts(name, params, false, body, Some(&at))?;
                self.macros
                    .insert(mac.name.to_string(), MacroEntry::Defined(Rc::new(mac)));
                Ok(())
            }
        }
    }

    fn push_main(&mut self, filename: &str) {
        let path = PathBuf::from(filename);
        let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        self.files.push(FileInfo {
            real_path: path,
            canonical,
            depth: 0,
            found_dir: None,
            system: false,
        });
    }
}

/// Split `NAME(PARAM, ...)` into the name and its parameters; a plain
/// `NAME` has none. A malformed list (no closing parenthesis, text after
/// it, or an empty parameter between commas) yields an empty parameter,
/// which the caller rejects as not an identifier. `NAME()` has no
/// parameters.
fn split_function_like(spelling: &str) -> (&str, Option<Vec<String>>) {
    let Some((name, rest)) = spelling.split_once('(') else {
        return (spelling, None);
    };
    let Some(inner) = rest.strip_suffix(')') else {
        return (name, Some(vec![String::new()]));
    };
    if inner.contains(['(', ')']) {
        return (name, Some(vec![String::new()]));
    }
    if inner.trim().is_empty() {
        return (name, Some(Vec::new()));
    }
    let params = inner
        .split(',')
        .map(|param| param.trim().to_string())
        .collect();
    (name, Some(params))
}

#[cfg(test)]
mod tests;
