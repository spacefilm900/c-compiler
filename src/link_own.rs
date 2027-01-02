//! `--backend=hcc` with `-c` or `--link`: assemble the own back end's
//! output and link programs with the system C compiler driver
//! (docs/BACKEND_DESIGN.md, section 12).
//!
//! The driver is `$HCC_CC` when set, else `cc` on `PATH`. It is used only
//! as a black-box tool: it assembles the `.s` files the back end writes
//! and links them with the C library, the start-up files and the other
//! inputs. Clang is not needed on this path. Inputs and options keep their
//! command-line order, as with the LLVM path's `--link`. A program that
//! uses `<threads.h>` on a C library without one gets hcc's runtime,
//! `lib/threads.c`, compiled by this back end too.

use std::ffi::OsString;
use std::io::{self, Write};
use std::process::Command;

use crate::backend::opt::Passes;
use crate::driver::{compile_source, own_assembly, read_source, LinkArg, Options};
use crate::link::{
    declares_c11_threads, is_foreign_source, needs_threads_runtime, runtime_ir, threads_runtime,
    Scratch,
};

/// The system C compiler driver.
fn cc() -> String {
    std::env::var("HCC_CC").unwrap_or_else(|_| "cc".to_string())
}

/// Run the C compiler driver; the exit status for hcc.
fn run_cc(args: &[OsString], what: &str) -> i32 {
    let cc = cc();
    match Command::new(&cc).args(args).status() {
        Ok(status) if status.success() => 0,
        Ok(status) => {
            let _ = writeln!(io::stderr(), "hcc: error: {cc} failed to {what} ({status})");
            1
        }
        Err(err) => {
            let _ = writeln!(
                io::stderr(),
                "hcc: error: cannot run '{cc}' to {what}: {err}; install a C compiler \
                 driver (GCC or Clang) or set HCC_CC to its path"
            );
            1
        }
    }
}

fn scratch() -> Result<Scratch, i32> {
    Scratch::new().map_err(|err| {
        let _ = writeln!(
            io::stderr(),
            "hcc: error: cannot create a temporary directory for the assembly: {err}",
            err = crate::deps::plain_error(&err)
        );
        1
    })
}

/// The assembler options for the own back end's output under `passes`.
///
/// With `align` (`-O1` and above, M29) the GNU assembler pads with
/// segment prefixes or NOPs so that no conditional jump, fused
/// compare-and-jump or unconditional jump crosses or ends on a 32-byte
/// boundary (GNU `as` manual, i386 options,
/// `-mbranches-within-32B-boundaries`). Measured on many random code
/// layouts (docs/BACKEND_PROFILE_M29.md), this makes the hot loops of the
/// benchmarks faster and much less sensitive to where the linker puts
/// them, for about 1.5% more `.text`. The listing that `-S` writes is the
/// same; only the encoding hcc asks the assembler for differs.
/// Whether the C compiler driver is Clang (from its `--version` banner).
/// If it cannot be run or says nothing, it is taken as GCC's driver.
fn driver_is_clang() -> bool {
    static IS_CLANG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *IS_CLANG.get_or_init(|| {
        Command::new(cc()).arg("--version").output().is_ok_and(|o| {
            String::from_utf8_lossy(&o.stdout)
                .to_ascii_lowercase()
                .contains("clang")
        })
    })
}

pub(crate) fn assembler_options(passes: Passes) -> Vec<OsString> {
    branch_alignment(passes, driver_is_clang())
}

/// The assembler option for branch alignment, in the form the driver
/// takes: GCC's driver passes `-Wa,` options on to the assembler, Clang's
/// driver takes `-mbranches-within-32B-boundaries` itself for its
/// integrated assembler and rejects the `-Wa,` form. Clang's assembler
/// aligns a little differently from GNU `as` (the measurements of M29
/// used GNU `as`), but keeps the same rule: no jump crosses or ends on a
/// 32-byte boundary.
fn branch_alignment(passes: Passes, clang: bool) -> Vec<OsString> {
    if !passes.align || passes.align_o2 {
        Vec::new()
    } else if clang {
        vec!["-mbranches-within-32B-boundaries".into()]
    } else {
        vec!["-Wa,-mbranches-within-32B-boundaries".into()]
    }
}

/// `-c`: assemble `asm` (generated from `input`) into the object `output`.
pub(crate) fn assemble(asm: &str, input: &str, output: &str, passes: Passes) -> i32 {
    let scratch = match scratch() {
        Ok(scratch) => scratch,
        Err(status) => return status,
    };
    let path = scratch.path_with(0, input, "s");
    if let Err(err) = std::fs::write(&path, asm) {
        let _ = writeln!(
            io::stderr(),
            "{}: error: {err}",
            path.display(),
            err = crate::deps::plain_error(&err)
        );
        return 1;
    }
    let mut args = assembler_options(passes);
    args.extend([
        "-c".into(),
        path.into_os_string(),
        "-o".into(),
        output.into(),
    ]);
    run_cc(&args, &format!("assemble '{output}'"))
}

/// `--link`: the file to put on the link line for the own back end's
/// assembly `path`. Without assembler options that is `path` itself; with
/// them it is assembled to an object first, so the options apply to hcc's
/// output only and not to `.s` files the user names.
fn own_input(path: std::path::PathBuf, passes: Passes) -> Result<OsString, i32> {
    let options = assembler_options(passes);
    if options.is_empty() {
        return Ok(path.into_os_string());
    }
    let object = path.with_extension("o");
    let mut args = options;
    args.extend([
        "-c".into(),
        path.into_os_string(),
        "-o".into(),
        object.clone().into_os_string(),
    ]);
    match run_cc(&args, &format!("assemble '{}'", object.display())) {
        0 => Ok(object.into_os_string()),
        status => Err(status),
    }
}

/// `--link`: compile each C input to assembly and link the program.
pub(crate) fn link_own(options: &Options) -> i32 {
    let output = options.output.as_deref().expect("checked by parse_args");
    let scratch = match scratch() {
        Ok(scratch) => scratch,
        Err(status) => return status,
    };
    let mut args: Vec<OsString> = Vec::new();
    let mut uses_threads = false;
    for (index, item) in options.link_line.iter().enumerate() {
        let input = match item {
            LinkArg::Option(option) => {
                args.extend(option.iter().map(Into::into));
                continue;
            }
            LinkArg::File(input) => input,
        };
        if is_foreign_source(input) || input.ends_with(".ll") || input.ends_with(".bc") {
            let _ = writeln!(
                io::stderr(),
                "{input}: error: hcc --backend=hcc takes C sources (.c, .i), assembly \
                 (.s), objects and libraries"
            );
            return 1;
        }
        if !options.is_c_input(options.input_index_of_link_file(index), input) {
            if let Some(preprocess) =
                options.assembly_input(options.input_index_of_link_file(index), input)
            {
                // Stage every assembly input as a .s file, so that cc treats
                // it as assembly even when -x assembler named a file such as
                // helper.c, or the input is standard input.
                if true {
                    let source = match read_source(input) {
                        Ok(text) => text,
                        Err(status) => return status,
                    };
                    crate::driver::dep_begin(options);
                    let text = if preprocess {
                        let mut pp = options.pp.clone();
                        pp.gnu = true;
                        pp.definitions.insert(
                            0,
                            crate::pp::CliMacro::Define {
                                name: "__ASSEMBLER__".to_string(),
                                replacement: Some("1".to_string()),
                            },
                        );
                        let display = if input == "-" { "<stdin>" } else { input };
                        match crate::pp::preprocess_assembly(&source, display, &pp) {
                            Ok(text) => text,
                            Err(diag) => {
                                let _ = writeln!(io::stderr(), "{diag}");
                                return 1;
                            }
                        }
                    } else {
                        source
                    };
                    let path =
                        scratch.path_with(index, if input == "-" { "stdin" } else { input }, "s");
                    if let Err(err) = std::fs::write(&path, text) {
                        let _ = writeln!(
                            io::stderr(),
                            "{}: error: {err}",
                            path.display(),
                            err = crate::deps::plain_error(&err)
                        );
                        return 1;
                    }
                    let status = crate::driver::dep_end(
                        options,
                        options.input_index_of_link_file(index),
                        input,
                    );
                    if status != 0 {
                        return status;
                    }
                    args.push(path.into_os_string());
                    continue;
                }
            }
            // A name starting with '-' or '@' would be read as an option or
            // a response file.
            let literal = if input.starts_with('-') || input.starts_with('@') {
                format!("./{input}")
            } else {
                input.clone()
            };
            args.push(literal.into());
            continue;
        }
        let source = match read_source(input) {
            Ok(text) => text,
            Err(status) => return status,
        };
        crate::driver::dep_begin(options);
        let compiled = match compile_source(options, input, &source) {
            Ok(compiled) => compiled,
            Err(status) => return status,
        };
        let status =
            crate::driver::dep_end(options, options.input_index_of_link_file(index), input);
        if status != 0 {
            return status;
        }
        uses_threads |= declares_c11_threads(&compiled.ir);
        let asm = match own_assembly(options, input, &compiled.ir) {
            Ok(asm) => asm,
            Err(status) => return status,
        };
        let path = scratch.path_with(index, input, "s");
        if let Err(err) = std::fs::write(&path, asm) {
            let _ = writeln!(
                io::stderr(),
                "{}: error: {err}",
                path.display(),
                err = crate::deps::plain_error(&err)
            );
            return 1;
        }
        match own_input(path, options.own_passes) {
            Ok(input) => args.push(input),
            Err(status) => return status,
        }
    }
    if uses_threads {
        if needs_threads_runtime(options.pp.target, &options.pp.system_dirs) {
            // The C library has no <threads.h>: build hcc's own runtime
            // with this back end too, as the LLVM path builds it with its.
            let Some(runtime) = threads_runtime() else {
                let _ = writeln!(
                    io::stderr(),
                    "hcc: error: the program uses <threads.h>, which needs lib/threads.c on \
                     this system, but it was not found next to hcc (expected ../lib/threads.c)"
                );
                return 1;
            };
            let name = runtime.display().to_string();
            let asm = match runtime_ir(options, &runtime)
                .and_then(|ir| own_assembly(options, &name, &ir))
            {
                Ok(asm) => asm,
                Err(status) => return status,
            };
            let path = scratch.path_with(usize::MAX, "threads.c", "s");
            if let Err(err) = std::fs::write(&path, asm) {
                let _ = writeln!(
                    io::stderr(),
                    "{}: error: {err}",
                    path.display(),
                    err = crate::deps::plain_error(&err)
                );
                return 1;
            }
            match own_input(path, options.own_passes) {
                Ok(input) => args.push(input),
                Err(status) => return status,
            }
        }
        args.push("-pthread".into());
    }
    args.push("-o".into());
    args.push(output.into());
    run_cc(&args, &format!("link '{output}'"))
}

/// Run a linker query with no input files (such as `hcc --backend=hcc -Wl,--version`).
pub(crate) fn run_linker_query(options: &Options) -> i32 {
    let mut args: Vec<OsString> = Vec::new();
    for item in &options.link_line {
        if let LinkArg::Option(opt) = item {
            args.extend(opt.iter().map(Into::into));
        }
    }
    let cc = cc();
    match Command::new(&cc).args(&args).status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(err) => {
            let _ = writeln!(io::stderr(), "hcc: error: cannot run '{cc}': {err}");
            1
        }
    }
}

/// `-c` on an assembly file (`.s`, `.S`, `.sx`, or `-x assembler*`).
pub(crate) fn assemble_unit(options: &Options, input: &str, preprocess: bool, output: &str) -> i32 {
    let _scratch;
    let source_path: OsString = if preprocess || input == "-" {
        let source = match read_source(input) {
            Ok(text) => text,
            Err(status) => return status,
        };
        let text = if preprocess {
            let mut pp = options.pp.clone();
            pp.gnu = true;
            pp.definitions.insert(
                0,
                crate::pp::CliMacro::Define {
                    name: "__ASSEMBLER__".to_string(),
                    replacement: Some("1".to_string()),
                },
            );
            let display = if input == "-" { "<stdin>" } else { input };
            match crate::pp::preprocess_assembly(&source, display, &pp) {
                Ok(text) => text,
                Err(diag) => {
                    let _ = writeln!(io::stderr(), "{diag}");
                    return 1;
                }
            }
        } else {
            source
        };
        let s = match scratch() {
            Ok(s) => s,
            Err(status) => return status,
        };
        let path = s.path_with(0, if input == "-" { "stdin" } else { input }, "s");
        if let Err(err) = std::fs::write(&path, text) {
            let _ = writeln!(
                io::stderr(),
                "{}: error: {err}",
                path.display(),
                err = crate::deps::plain_error(&err)
            );
            return 1;
        }
        _scratch = s;
        path.into_os_string()
    } else if input.starts_with('@') || input.starts_with('-') {
        format!("./{input}").into()
    } else {
        input.into()
    };
    let mut args: Vec<OsString> = Vec::new();
    for a in &options.asm_args {
        args.push(format!("-Wa,{a}").into());
    }
    // The file may have any name, and preprocessing is already done.
    args.extend([
        "-x".into(),
        "assembler".into(),
        "-c".into(),
        source_path,
        "-o".into(),
        output.into(),
    ]);
    run_cc(&args, &format!("assemble '{output}'"))
}

#[cfg(test)]
mod m29_tests {
    use super::*;

    #[test]
    fn branch_alignment_option_fits_the_driver() {
        let align = Passes {
            align: true,
            ..Passes::NONE
        };
        assert_eq!(
            branch_alignment(align, false),
            vec![OsString::from("-Wa,-mbranches-within-32B-boundaries")]
        );
        assert_eq!(
            branch_alignment(align, true),
            vec![OsString::from("-mbranches-within-32B-boundaries")]
        );
        assert!(branch_alignment(Passes::NONE, true).is_empty());
        assert_eq!(
            branch_alignment(Passes::O1, false),
            vec![OsString::from("-Wa,-mbranches-within-32B-boundaries")]
        );
        assert_eq!(
            branch_alignment(Passes::O1, true),
            vec![OsString::from("-mbranches-within-32B-boundaries")]
        );
        assert!(branch_alignment(Passes::O2, false).is_empty());
        assert!(branch_alignment(Passes::O2, true).is_empty());
        let o2_align = Passes {
            align: true,
            align_o2: true,
            ..Passes::NONE
        };
        assert!(branch_alignment(o2_align, false).is_empty());
        assert!(branch_alignment(o2_align, true).is_empty());
    }
}
