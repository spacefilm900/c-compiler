//! Dependency output: `-M`, `-MM`, `-MD`, `-MMD`, `-MF`, `-MT`,
//! `-MQ` and `-MP`, following GCC and Clang.
//!
//! The preprocessor records each header it opens (see
//! [`crate::pp`]); the driver turns the list into a make rule.

use std::cell::RefCell;
use std::path::Path;

/// One header opened by the preprocessor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Include {
    /// The path as opened, for example `inc/a.h`.
    pub(crate) path: String,
    /// Found in a system directory (or included by a system header).
    pub(crate) system: bool,
}

thread_local! {
    static RECORDING: RefCell<Option<Vec<Include>>> = const { RefCell::new(None) };
}

/// Start recording the headers opened on this thread.
pub(crate) fn start_recording() {
    RECORDING.with(|slot| *slot.borrow_mut() = Some(Vec::new()));
}

/// Stop recording and return the headers opened since [`start_recording`],
/// in order, without repeats.
pub(crate) fn take_recording() -> Vec<Include> {
    let mut list = RECORDING
        .with(|slot| slot.borrow_mut().take())
        .unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    list.retain(|inc| seen.insert(inc.path.clone()));
    list
}

/// Note a header the preprocessor opened, if recording is on.
pub(crate) fn note_include(path: &Path, system: bool) {
    RECORDING.with(|slot| {
        if let Some(list) = slot.borrow_mut().as_mut() {
            list.push(Include {
                path: clean_path(&path.to_string_lossy()),
                system,
            });
        }
    });
}

/// Drop leading `./` pieces, as GCC and Clang do for `-I./inc`.
fn clean_path(path: &str) -> String {
    let mut rest = path;
    while let Some(stripped) = rest.strip_prefix("./") {
        rest = stripped;
    }
    rest.to_string()
}

/// Which dependency option was given, and whether system headers are listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DepMode {
    /// `-M` or `-MD`: list every header.
    All,
    /// `-MM` or `-MMD`: leave out system headers.
    User,
}

/// The dependency options of one command line.
#[derive(Clone, Debug, Default)]
pub(crate) struct DepOptions {
    pub(crate) mode: Option<DepMode>,
    /// `-M` or `-MM`: write dependencies instead of compiling.
    pub(crate) only: bool,
    pub(crate) output: Option<String>,
    /// `-MT`/`-MQ` targets, in command-line order; `true` means `-MQ`.
    pub(crate) targets: Vec<(String, bool)>,
    pub(crate) phony: bool,
    /// `-MF`, `-MT`, `-MQ` or `-MP` was given.
    pub(crate) side_option: bool,
    /// The `-o` name as given on the command line, before any default.
    pub(crate) explicit_output: Option<String>,
}

impl DepOptions {
    pub(crate) fn active(&self) -> bool {
        self.mode.is_some()
    }
}

/// What the command does with its inputs, which decides the default
/// target and dependency file names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Link,
    Object,
    Assembly,
    Preprocess,
}

/// The file name stem of `path`: `sub/d.c` gives `d`.
fn stem(path: &str) -> String {
    if path == "-" {
        return "-".to_string();
    }
    Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// Replace the extension of `path` with `.d`: `build/x.o` gives `build/x.d`.
fn with_d(path: &str) -> String {
    let p = Path::new(path);
    let mut out = p.to_path_buf();
    out.set_extension("d");
    out.to_string_lossy().into_owned()
}

/// Quote `name` for a makefile: a space or tab gets a backslash (and so does
fn quote(name: &str) -> String {
    let mut out = String::new();
    let mut backslashes = 0;
    for ch in name.chars() {
        match ch {
            '\\' => {
                backslashes += 1;
                out.push(ch);
                continue;
            }
            ' ' | '\t' => {
                for _ in 0..=backslashes {
                    out.push('\\');
                }
            }
            '#' => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                out.push('\\');
            }
            '$' => {
                out.push('$');
            }
            _ => {}
        }
        backslashes = 0;
        out.push(ch);
    }
    out
}

/// The default target of one input.
pub(crate) fn default_target(
    action: Action,
    input: &str,
    output: Option<&str>,
    inputs: usize,
) -> String {
    match action {
        Action::Preprocess => match output {
            Some(out) if out != "-" => out.to_string(),
            _ => format!("{}.o", stem(input)),
        },
        Action::Object | Action::Assembly => match output {
            Some(out) if inputs == 1 && out != "-" => out.to_string(),
            _ => {
                format!("{}.o", stem(input))
            }
        },
        Action::Link => match output {
            Some(out) => out.to_string(),
            None => format!("{}.o", stem(input)),
        },
    }
}

/// Where the rule of one input goes with `-MD`/`-MMD`.
pub(crate) fn default_dep_file(
    action: Action,
    input: &str,
    output: Option<&str>,
    inputs: usize,
) -> String {
    match action {
        Action::Preprocess => {
            if output == Some("-") {
                "-.d".to_string()
            } else {
                format!("{}.d", stem(input))
            }
        }
        Action::Object | Action::Assembly => match output {
            Some(out) if inputs == 1 && out != "-" => with_d(out),
            _ => format!("{}.d", stem(input)),
        },
        Action::Link => match output {
            Some(out) => with_d(out),
            None => format!("{}.d", stem(input)),
        },
    }
}

/// Format the make rule for one input.
pub(crate) fn format_rule(
    deps: &DepOptions,
    target: &str,
    input: &str,
    includes: &[Include],
) -> String {
    let mut names: Vec<String> = Vec::new();
    if deps.targets.is_empty() {
        names.push(quote(target));
    } else {
        for (name, quoted) in &deps.targets {
            names.push(if *quoted { quote(name) } else { name.clone() });
        }
    }
    let mut prereqs: Vec<String> = Vec::new();
    if input != "-" {
        prereqs.push(clean_path(input));
    }
    let user_only = deps.mode == Some(DepMode::User);
    for inc in includes {
        if user_only && inc.system {
            continue;
        }
        prereqs.push(inc.path.clone());
    }
    let mut out = String::new();
    out.push_str(&names.join(" "));
    out.push(':');
    // Wrap long lines the way GCC does: " \\" then a space.
    let mut column = out.chars().count();
    for prereq in &prereqs {
        let q = quote(prereq);
        let len = q.chars().count();
        if column + 1 + len > 76 && column > 0 {
            out.push_str(" \\\n ");
            column = 1;
        } else {
            out.push(' ');
            column += 1;
        }
        out.push_str(&q);
        column += len;
    }
    out.push('\n');
    if deps.phony {
        for prereq in prereqs.iter().skip(usize::from(input != "-")) {
            out.push_str(&quote(prereq));
            out.push_str(":\n");
        }
    }
    out
}

/// Append or write `text` to `path`, or to standard output for `-`.
pub(crate) fn write_deps(path: Option<&str>, text: &str, append: bool) -> Result<(), String> {
    use std::io::Write;
    match path {
        None | Some("-") => {
            let stdout = std::io::stdout();
            let mut lock = stdout.lock();
            lock.write_all(text.as_bytes())
                .and_then(|()| lock.flush())
                .map_err(|err| {
                    format!(
                        "cannot write the dependency list to standard output: {}",
                        plain_error(&err)
                    )
                })
        }
        Some(path) => {
            let result = if append {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .and_then(|mut f| f.write_all(text.as_bytes()))
            } else {
                std::fs::write(path, text)
            };
            result.map_err(|err| {
                format!(
                    "cannot write the dependency file '{path}': {}",
                    plain_error(&err)
                )
            })
        }
    }
}

/// The system's reason for an I/O error, without Rust's " (os error N)"
/// suffix. Errors that are not from the operating system are unchanged.
pub(crate) fn plain_error(err: &std::io::Error) -> String {
    let text = err.to_string();
    if err.raw_os_error().is_some() {
        if let Some(start) = text.rfind(" (os error ") {
            if text.ends_with(')') {
                return text[..start].to_string();
            }
        }
    }
    text
}
