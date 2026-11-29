//! Tokens of the LLVM IR text hcc writes (LLVM Language Reference,
//! "Identifiers", "Simple Constants" and "Comments").
//!
//! Local names start with `%`, global names with `@`; either may be
//! quoted, with `\xx` hex escapes. A label definition is a name followed
//! directly by `:`. Comments run from `;` to the end of the line.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tok {
    Local(String),
    Global(String),
    /// `$name`, a COMDAT.
    Comdat(String),
    /// `#N`, an attribute group reference.
    AttrGroup(String),
    LabelDef(String),
    /// A decimal integer, possibly negative, as written.
    Int(String),
    /// A floating constant as written (`1.5e+00`, `0x3FF8...`, `0xK...`).
    Float(String),
    /// A quoted string, `"..."`, with escapes decoded.
    Str(Vec<u8>),
    /// A `c"..."` byte string, with escapes decoded.
    CStr(Vec<u8>),
    /// A keyword or type name (`define`, `i32`, `x`, `zeroinitializer`).
    Word(String),
    Punct(char),
    Ellipsis,
    Eof,
}

/// A token and the line it starts on.
#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub line: usize,
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'$' | b'.' | b'_')
}

fn is_word_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'.' | b'$')
}

/// Decode `"..."` starting at `at` (the opening quote). Returns the bytes
/// and the index after the closing quote.
fn quoted(src: &[u8], at: usize, line: usize) -> Result<(Vec<u8>, usize), String> {
    let mut out = Vec::new();
    let mut i = at + 1;
    loop {
        match src.get(i) {
            None => return Err(format!("line {line}: unterminated string")),
            Some(b'"') => return Ok((out, i + 1)),
            Some(b'\\') => {
                if src.get(i + 1) == Some(&b'\\') {
                    out.push(b'\\');
                    i += 2;
                    continue;
                }
                let hex = src
                    .get(i + 1..i + 3)
                    .and_then(|pair| std::str::from_utf8(pair).ok())
                    .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                    .ok_or_else(|| format!("line {line}: bad escape in string"))?;
                out.push(hex);
                i += 3;
            }
            Some(&byte) => {
                out.push(byte);
                i += 1;
            }
        }
    }
}

fn name_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into())
}

/// Split `text` into tokens.
pub fn tokenize(text: &str) -> Result<Vec<Token>, String> {
    let src = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1;
    while i < src.len() {
        let byte = src[i];
        match byte {
            b'\n' => {
                line += 1;
                i += 1;
            }
            b' ' | b'\t' | b'\r' => i += 1,
            b';' => {
                while i < src.len() && src[i] != b'\n' {
                    i += 1;
                }
            }
            b'%' | b'@' | b'$' | b'#' => {
                let (name, next) = if src.get(i + 1) == Some(&b'"') {
                    let (bytes, next) = quoted(src, i + 1, line)?;
                    (name_text(bytes), next)
                } else {
                    let mut end = i + 1;
                    while end < src.len() && is_name_byte(src[end]) {
                        end += 1;
                    }
                    if end == i + 1 {
                        return Err(format!("line {line}: empty name after '{}'", byte as char));
                    }
                    (text[i + 1..end].to_string(), end)
                };
                let tok = match byte {
                    b'%' => Tok::Local(name),
                    b'@' => Tok::Global(name),
                    b'$' => Tok::Comdat(name),
                    _ => Tok::AttrGroup(name),
                };
                out.push(Token { tok, line });
                i = next;
            }
            b'"' => {
                let (bytes, next) = quoted(src, i, line)?;
                if src.get(next) == Some(&b':') {
                    out.push(Token {
                        tok: Tok::LabelDef(name_text(bytes)),
                        line,
                    });
                    i = next + 1;
                } else {
                    out.push(Token {
                        tok: Tok::Str(bytes),
                        line,
                    });
                    i = next;
                }
            }
            b'c' if src.get(i + 1) == Some(&b'"') => {
                let (bytes, next) = quoted(src, i + 1, line)?;
                out.push(Token {
                    tok: Tok::CStr(bytes),
                    line,
                });
                i = next;
            }
            b'.' if src[i..].starts_with(b"...") => {
                out.push(Token {
                    tok: Tok::Ellipsis,
                    line,
                });
                i += 3;
            }
            b'0'..=b'9' | b'-' | b'+' => {
                let mut end = i + 1;
                while end < src.len() && (src[end].is_ascii_alphanumeric() || src[end] == b'.')
                    || (end < src.len()
                        && matches!(src[end], b'+' | b'-')
                        && matches!(src[end - 1], b'e' | b'E')
                        && !src[i..end].starts_with(b"0x"))
                {
                    end += 1;
                }
                let word = &text[i..end];
                if src.get(end) == Some(&b':') && word.bytes().all(|b| b.is_ascii_digit()) {
                    out.push(Token {
                        tok: Tok::LabelDef(word.to_string()),
                        line,
                    });
                    i = end + 1;
                    continue;
                }
                let digits = word.trim_start_matches(['-', '+']);
                let tok = if digits.starts_with("0x")
                    || word.contains(['.', 'e', 'E'])
                    || digits == "inf"
                    || digits == "nan"
                {
                    Tok::Float(word.to_string())
                } else if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                    Tok::Int(word.to_string())
                } else {
                    return Err(format!("line {line}: bad number '{word}'"));
                };
                out.push(Token { tok, line });
                i = end;
            }
            _ if is_word_start(byte) => {
                let mut end = i + 1;
                while end < src.len() && is_name_byte(src[end]) {
                    end += 1;
                }
                let word = text[i..end].to_string();
                if src.get(end) == Some(&b':') {
                    out.push(Token {
                        tok: Tok::LabelDef(word),
                        line,
                    });
                    i = end + 1;
                } else {
                    out.push(Token {
                        tok: Tok::Word(word),
                        line,
                    });
                    i = end;
                }
            }
            b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'<' | b'>' | b',' | b'=' | b'*' | b'!'
            | b'|' => {
                out.push(Token {
                    tok: Tok::Punct(byte as char),
                    line,
                });
                i += 1;
            }
            _ => {
                return Err(format!(
                    "line {line}: unexpected character '{}'",
                    byte as char
                ))
            }
        }
    }
    out.push(Token {
        tok: Tok::Eof,
        line,
    });
    Ok(out)
}
