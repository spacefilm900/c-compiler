//! Functions of Windows system headers that were left without a body (see
//! `Parser::skip_inline_asm_body`). Other functions of those headers may
//! call them, so once the IR exists this follows what the program reaches.

use crate::ast::{TopDecl, TranslationUnit};
use crate::diag::Diagnostic;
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

/// What the last parse on this thread left out.
pub(super) fn remember(skipped: &HashSet<String>, header_defs: Vec<(String, String)>) {
    RECORD.with(|record| {
        *record.borrow_mut() = Record {
            skipped: skipped.clone(),
            header_defs,
        };
    });
}

/// After semantic analysis: use linker names, for `__asm__` labels.
pub(crate) fn resolve_symbols(unit: &TranslationUnit) {
    if !crate::target::current().is_windows() {
        return;
    }
    RECORD.with(|record| {
        let mut record = record.borrow_mut();
        if record.skipped.is_empty() {
            return;
        }
        let mut labels = HashMap::new();
        for decl in &unit.decls {
            if let TopDecl::Func(func) = decl {
                if func.symbol != func.name {
                    labels.insert(func.name.clone(), func.symbol.clone());
                }
            }
        }
        let label = |name: &String| labels.get(name).unwrap_or(name).clone();
        record.skipped = record.skipped.iter().map(label).collect();
        record.header_defs = record
            .header_defs
            .iter()
            .map(|(_, name)| (label(name), name.clone()))
            .collect();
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

/// Rejects IR in which the program can reach a function left without its
/// body through other functions or objects of the system headers. The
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
    // What each definition refers to, and the definitions to start from.
    let mut refers: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut work: Vec<(&str, &str)> = Vec::new();
    let mut inside: Option<&str> = None;
    for line in ir.lines() {
        if let Some(owner) = inside {
            if line == "}" {
                inside = None;
            } else {
                let found = symbols(line);
                refers.entry(owner).or_default().extend(found);
            }
        } else if line.starts_with("define ") || line.starts_with('@') {
            let found = symbols(line);
            let Some((&owner, rest)) = found.split_first() else {
                continue;
            };
            let value = match line.split_once(" = ") {
                Some((_, value)) if line.starts_with('@') => value,
                _ => line,
            };
            let local = value
                .split(' ')
                .take(3)
                .any(|word| matches!(word, "internal" | "private" | "available_externally"));
            if line.starts_with("define ") {
                inside = Some(owner);
                if !local || !header.contains_key(owner) {
                    work.push((owner, ""));
                }
            } else if !local {
                work.push((owner, ""));
            }
            refers.entry(owner).or_default().extend(rest);
        }
    }
    work.reverse();
    let mut parent: HashMap<&str, &str> = HashMap::new();
    while let Some((symbol, from)) = work.pop() {
        if parent.contains_key(symbol) {
            continue;
        }
        parent.insert(symbol, from);
        if record.skipped.contains(symbol) {
            let mut path = vec![symbol];
            let mut at = from;
            while !at.is_empty() {
                path.push(at);
                at = parent[at];
            }
            let names: HashSet<&str> = path
                .iter()
                .filter_map(|step| header.get(step).copied())
                .collect();
            let place = tokens.iter().find(|token| {
                token.kind == TokenKind::Ident
                    && names.contains(&*token.spelling)
                    && !crate::target::in_windows_system_header(&token.filename)
            });
            let through = place.map_or(from, |token| &*token.spelling);
            return Err(Diagnostic::new(
                place.map_or(filename, |token| &*token.filename),
                place.map_or(1, |token| token.line),
                place.map_or(1, |token| token.column),
                format!(
                    "'{}' uses '{symbol}', which is defined in a system header with asm operands; \
                     those are not supported",
                    if through.is_empty() {
                        "this program"
                    } else {
                        through
                    }
                ),
            ));
        }
        if let Some(next) = refers.get(symbol) {
            work.extend(next.iter().map(|&next| (next, symbol)));
        }
    }
    Ok(())
}
