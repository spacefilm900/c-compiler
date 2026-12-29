//! Functions that Windows system headers define, and which of them a
//! program reaches through the generated IR.
//!
//! Two things depend on that. A function left without a body (see
//! `Parser::skip_inline_asm_body`) must not be reachable. And on the MSVC
//! target, where every `inline` definition would otherwise land in the
//! object file, the ones nothing reaches are left out: the Windows SDK's
//! headers define many that call into libraries a program need not link.

use crate::ast::{TopDecl, TranslationUnit};
use crate::diag::Diagnostic;
use crate::irgen::llvm_name_text;
use crate::token::{Token, TokenKind};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
struct Record {
    skipped: HashSet<String>,
    /// Linker name and C name of each function a system header defines.
    header_defs: Vec<(String, String)>,
}

thread_local! {
    static RECORD: RefCell<Record> = RefCell::new(Record::default());
}

/// What the last parse on this thread found.
pub(super) fn remember(skipped: &HashSet<String>, header_defs: Vec<(String, String)>) {
    RECORD.with(|record| {
        *record.borrow_mut() = Record {
            skipped: skipped.clone(),
            header_defs,
        };
    });
}

/// The name as [`symbols`] returns it.
fn ir_name(name: &str) -> String {
    let text = llvm_name_text(name);
    text.strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .map_or(text.clone(), str::to_string)
}

/// Uses linker names (for `__asm__` labels and `renames`) in IR's spelling.
pub(crate) fn resolve_symbols(unit: &TranslationUnit, renames: &HashMap<String, String>) {
    if !crate::target::current().is_windows() {
        return;
    }
    RECORD.with(|record| {
        let mut record = record.borrow_mut();
        let mut labels = HashMap::new();
        for decl in &unit.decls {
            if let TopDecl::Func(func) = decl {
                let name = renames.get(&func.symbol).unwrap_or(&func.symbol);
                labels.insert(func.name.as_str(), ir_name(name));
            }
        }
        let label = |name: &String| {
            labels
                .get(name.as_str())
                .cloned()
                .unwrap_or_else(|| ir_name(name))
        };
        record.skipped = record.skipped.iter().map(label).collect();
        for (symbol, name) in &mut record.header_defs {
            *symbol = label(name);
        }
    });
}

/// The `@name` symbols in a line of IR, outside string constants.
fn symbols(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let quoted_end = |from: usize| {
            bytes[from + 1..]
                .iter()
                .position(|&b| b == b'"')
                .map_or(bytes.len(), |n| from + 1 + n)
        };
        match bytes[at] {
            b'"' => at = quoted_end(at),
            b'@' if bytes.get(at + 1) == Some(&b'"') => {
                let end = quoted_end(at + 1);
                out.push(&line[at + 2..end]);
                at = end;
            }
            b'@' => {
                let end = bytes[at + 1..]
                    .iter()
                    .position(|b| !(b.is_ascii_alphanumeric() || b"-._$".contains(b)))
                    .map_or(bytes.len(), |n| at + 1 + n);
                out.push(&line[at + 1..end]);
                at = end;
                continue;
            }
            _ => {}
        }
        at += 1;
    }
    out
}

/// A definition that can be left out of the object file unless something
/// refers to it.
fn discardable(words: &str) -> bool {
    words.split(' ').take(3).any(|word| {
        matches!(word, "internal" | "private" | "available_externally")
            || (matches!(word, "linkonce_odr" | "weak_odr")
                && words.starts_with("define ")
                && crate::target::current().is_msvc())
    })
}

/// What each function and object defined in `lines` refers to, and the
/// definitions to start from.
struct Graph<'a> {
    refers: HashMap<&'a str, Vec<&'a str>>,
    roots: Vec<&'a str>,
}

/// With `keep_objects`, every object is a root too.
fn graph<'a>(
    lines: impl Iterator<Item = &'a str>,
    header: &HashSet<&str>,
    keep_objects: bool,
) -> Graph<'a> {
    let mut graph = Graph {
        refers: HashMap::new(),
        roots: Vec::new(),
    };
    let mut inside: Option<&'a str> = None;
    for line in lines {
        if let Some(owner) = inside {
            if line == "}" {
                inside = None;
            } else {
                let found = symbols(line);
                if !found.is_empty() {
                    graph.refers.entry(owner).or_default().extend(found);
                }
            }
        } else if line.starts_with("define ") || line.starts_with('@') {
            let found = symbols(line);
            let Some((&owner, rest)) = found.split_first() else {
                continue;
            };
            let root = if line.starts_with("define ") {
                inside = Some(owner);
                !discardable(line) || !header.contains(owner)
            } else {
                keep_objects || !discardable(line.split_once(" = ").map_or("", |(_, value)| value))
            };
            if root {
                graph.roots.push(owner);
            }
            if !rest.is_empty() {
                graph.refers.entry(owner).or_default().extend(rest);
            }
        }
    }
    graph
}

impl<'a> Graph<'a> {
    /// Every reachable symbol and the one it was reached from.
    fn reach(&self) -> HashMap<&'a str, &'a str> {
        let mut parent: HashMap<&str, &str> = HashMap::new();
        let mut work: Vec<(&str, &str)> = self.roots.iter().rev().map(|&r| (r, "")).collect();
        while let Some((symbol, from)) = work.pop() {
            if parent.contains_key(symbol) {
                continue;
            }
            parent.insert(symbol, from);
            if let Some(next) = self.refers.get(symbol) {
                work.extend(next.iter().rev().map(|&next| (next, symbol)));
            }
        }
        parent
    }
}

/// MSVC: drops the rendered header functions that nothing reaches.
pub(crate) fn drop_unreached(prelude: &str, functions: &mut Vec<String>) {
    if !crate::target::current().is_msvc() {
        return;
    }
    RECORD.with(|record| {
        let record = record.borrow();
        if record.header_defs.is_empty() {
            return;
        }
        let header: HashSet<&str> = record.header_defs.iter().map(|(s, _)| s.as_str()).collect();
        let graph = graph(
            prelude
                .lines()
                .chain(functions.iter().flat_map(|text| text.lines())),
            &header,
            // Objects all stay in the module, so what they name must stay.
            true,
        );
        let reached = graph.reach();
        let keep: Vec<bool> = functions
            .iter()
            .map(|text| {
                let owner = text
                    .lines()
                    .find(|line| line.starts_with("define "))
                    .and_then(|line| symbols(line).first().copied());
                owner.is_none_or(|owner| !header.contains(owner) || reached.contains_key(owner))
            })
            .collect();
        let mut keep = keep.into_iter();
        functions.retain(|_| keep.next().unwrap_or(true));
    });
}

/// Rejects IR in which the program can reach a function left without its
/// body, directly or through other functions or objects of the system
/// headers. Working from IR considers only resolved references. The
/// program's own functions and whatever the object file exports are the
/// starting points.
pub(crate) fn check_reach(ir: &str, filename: &str, tokens: &[Token]) -> Result<(), Diagnostic> {
    if !crate::target::current().is_windows() {
        return Ok(());
    }
    let record = RECORD.with(|record| std::mem::take(&mut *record.borrow_mut()));
    if record.skipped.is_empty() {
        return Ok(());
    }
    let header: HashMap<&str, &str> = record
        .header_defs
        .iter()
        .map(|(symbol, name)| (symbol.as_str(), name.as_str()))
        .collect();
    let owners: HashSet<&str> = header.keys().copied().collect();
    let parent = graph(ir.lines(), &owners, false).reach();
    let mut found: Vec<&str> = record
        .skipped
        .iter()
        .map(String::as_str)
        .filter(|symbol| parent.contains_key(symbol))
        .collect();
    found.sort_unstable();
    let Some(&symbol) = found.first() else {
        return Ok(());
    };
    let from = parent[symbol];
    if !used_through_header(&parent, symbol, &owners) {
        let place = tokens.iter().find(|token| {
            token.kind == TokenKind::Ident
                && &*token.spelling == symbol
                && !crate::target::in_windows_system_header(&token.filename)
        });
        return Err(Diagnostic::new(
            place.map_or(filename, |token| &*token.filename),
            place.map_or(1, |token| token.line),
            place.map_or(1, |token| token.column),
            format!(
                "'{symbol}' is defined in a system header with asm operands, which are not \
                 supported"
            ),
        ));
    }
    let mut names = HashSet::new();
    let mut at = from;
    while !at.is_empty() {
        names.extend(header.get(at).copied());
        at = parent[at];
    }
    let place = tokens.iter().find(|token| {
        token.kind == TokenKind::Ident
            && names.contains(&*token.spelling)
            && !crate::target::in_windows_system_header(&token.filename)
    });
    let through = match place {
        Some(token) => format!("'{}'", token.spelling),
        None if !from.is_empty() => format!("'{from}'"),
        None => "this program".to_string(),
    };
    Err(Diagnostic::new(
        place.map_or(filename, |token| &*token.filename),
        place.map_or(1, |token| token.line),
        place.map_or(1, |token| token.column),
        format!(
            "{through} uses '{symbol}', which is defined in a system header with asm operands; \
             those are not supported"
        ),
    ))
}

/// Whether the path that reaches `symbol` passes through a function that a
/// system header defines.
fn used_through_header<'a>(
    parent: &HashMap<&'a str, &'a str>,
    symbol: &'a str,
    header: &HashSet<&str>,
) -> bool {
    let mut at = parent[symbol];
    while !at.is_empty() {
        if header.contains(at) {
            return true;
        }
        at = parent[at];
    }
    false
}
