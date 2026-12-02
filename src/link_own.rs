//! `--backend=own` with `-c` or `--link`: assemble the own back end's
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

use crate::driver::{compile_source, own_assembly, read_source, LinkArg, Options};
use crate::link::{
    declares_c11_threads, is_c_source, is_foreign_source, needs_threads_runtime, runtime_ir,
    threads_runtime, Scratch,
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
            "hcc: error: cannot create a temporary directory for the assembly: {err}"
        );
        1
    })
}

/// `-c`: assemble `asm` (generated from `input`) into the object `output`.
pub(crate) fn assemble(asm: &str, input: &str, output: &str) -> i32 {
    let scratch = match scratch() {
        Ok(scratch) => scratch,
        Err(status) => return status,
    };
    let path = scratch.path_with(0, input, "s");
    if let Err(err) = std::fs::write(&path, asm) {
        let _ = writeln!(io::stderr(), "{}: error: {err}", path.display());
        return 1;
    }
    let args: Vec<OsString> = vec![
        "-c".into(),
        path.into_os_string(),
        "-o".into(),
        output.into(),
    ];
    run_cc(&args, &format!("assemble '{output}'"))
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
                "{input}: error: hcc --backend=own --link takes C sources (.c, .i), assembly \
                 (.s), objects and libraries"
            );
            return 1;
        }
        if !is_c_source(input) {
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
        let compiled = match compile_source(options, input, &source) {
            Ok(compiled) => compiled,
            Err(status) => return status,
        };
        uses_threads |= declares_c11_threads(&compiled.ir);
        let asm = match own_assembly(options, input, &compiled.ir) {
            Ok(asm) => asm,
            Err(status) => return status,
        };
        let path = scratch.path_with(index, input, "s");
        if let Err(err) = std::fs::write(&path, asm) {
            let _ = writeln!(io::stderr(), "{}: error: {err}", path.display());
            return 1;
        }
        args.push(path.into_os_string());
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
                let _ = writeln!(io::stderr(), "{}: error: {err}", path.display());
                return 1;
            }
            args.push(path.into_os_string());
        }
        args.push("-pthread".into());
    }
    args.push("-o".into());
    args.push(output.into());
    run_cc(&args, &format!("link '{output}'"))
}
