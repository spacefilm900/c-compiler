//! Command-line driver.
//!
//! By default `hcc FILE... [-o PROGRAM]` compiles C inputs and links them into
//! a program (`a.out`, or `a.exe` on Windows). `-c` writes object files, `-S`
//! writes assembly, `-E` writes preprocessed text, and `--dump-ir` writes
//! textual LLVM IR. `--dump-tokens`, `--dump-ast`,
//! `--dump-sema` and `--dump-ir` stop after that stage and write its dump
//! (to `-o FILE`, or standard output); see `docs/DEBUGGING.md`. `-I`, `-D`, and `-U` are
//! passed to the preprocessor. A bare `-D NAME` defines `NAME` as `1`.
//! `-std=gnu11` (the default) enables the GNU extensions listed in
//! [`crate::dialect`]; `-std=c11` is strict ISO C11. The last `-std` wins.
//! `-target TRIPLE` (or `--target=TRIPLE`) selects the machine; the host is
//! the default. `-isysroot DIR` names the C library headers' root (the
//! macOS SDK when compiling for `arm64-apple-macos` or `x86_64-apple-macos`).

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use crate::dialect::Dialect;
use crate::pp::{preprocess, CliMacro, PpOptions};
use crate::{compile_and_exit_with_options, CodegenOptions};

/// The release version, from `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The short usage shown after a command-line error.
const SHORT_USAGE: &str = "\
usage: hcc [options] FILE... [-o PROGRAM]
       hcc -c [options] FILE.c... [-o FILE.o]
       hcc -S [options] FILE.c... [-o FILE.s]
       hcc -E [options] FILE.c [-o FILE.i]
       hcc --dump-ir [options] FILE.c [-o FILE.ll]
       hcc --dump-STAGE [options] FILE.c [-o FILE]";

fn help_text() -> String {
    format!(
        "\
hcc {VERSION}: the Haviland C Compiler, C11 to programs, object files and LLVM IR

{SHORT_USAGE}

hcc compiles C source files and links them into a program, like cc.
Without -o, the program is called a.out (a.exe on Windows). By default,
hcc uses the LLVM library (version 18 or newer) to generate machine
code. --dump-ir writes LLVM IR instead, and --backend=hcc uses hcc's own
native back-end on x86-64 Linux.

Output:
  -o FILE         write the result to FILE (also -oFILE)
  -c              write an object file from C or assembly (a.o for a.c, unless -o is given)
  -S              write assembly (a.s for a.c, unless -o is given)
  --link          build a program (the default; kept for older commands)
  -E              preprocess only (also --dump-pp)
  -dM             with -E, list the defined macros instead
  --dump-tokens   stop after splitting the code into tokens (words and
                  symbols) and print them
  --dump-ast      stop after reading the code and print its structure
  --dump-sema     stop after checking the code and print the checked
                  structure
  --dump-ir       print the LLVM IR (to standard output unless -o is given)

Linking:
  By default, hcc compiles your C files and combines them with any other
  files you give it into one program. It normally uses LLVM and your
  system's linker to do this, and uses Clang when it can't. See
  docs/LLVM_LIBRARY.md for the details.

  -O0, -O1, -O2, -O3, -Os, -Oz
                  optimisation level for the IR and the program
  -l NAME, -L DIR, -Wl,ARGS, -pthread, -static
                  libraries, library directories and linker options
  -shared         link a shared library instead of a program
  -dynamiclib     on macOS, the same as -shared
  -install_name NAME, -compatibility_version VER, -current_version VER
                  on macOS, set the name and version numbers stored in a
                  shared library
  -rdynamic       let libraries the program loads use its functions and
                  variables
  --llvm-driver=library
                  always build the program with the LLVM library; stop
                  with an error if that isn't possible
  --llvm-driver=clang
                  always build the program with Clang

Preprocessor and input:
  -I DIR          add DIR to the include search path (CPATH and C_INCLUDE_PATH also work)
  -D NAME[=text]  define NAME as text, or as 1 if text is omitted
  -U NAME         undefine NAME
  -Wp,ARGS        pass options to the preprocessor
  -MD, -MMD       also write a dependency file for make (-MMD leaves out
                  system headers)
  -M, -MM         print the dependency list instead of compiling
  -MF FILE        write the dependency list to FILE
  -MT, -MQ TARGET set the name at the start of the list (-MQ protects
                  characters special to make)
  -MP             list each header on its own line, so make copes when
                  one is deleted
  -x LANG         set the kind of input: c, cpp-output, assembler, assembler-with-cpp or none
  -               read the source from standard input (with -E or -x)
  @FILE           read more options and file names from FILE

Language and debug:
  -std=gnu11      C11 plus GNU extensions (the default; gnu89 to gnu18 treated as gnu11)
  -std=c11        strict ISO C11 (c89 to c18 treated as c11)
  -g              accepted, but adds no debugging information yet
  -trigraphs      replace trigraphs (old codes such as ??= for #) under
                  -std=gnu11 too; -std=c11 always does
  -fgnu89-inline  treat inline functions as older versions of GCC did (the
                  GNU89 rules)
  -fPIC, -fPIE, -pie
                  accepted (hcc always builds code that can be loaded at any address)
  -fvisibility=MODE
                  set whether functions and variables can be seen outside a
                  shared library (default, hidden, internal or protected; no
                  effect on Windows)
  -fstack-protector, -fstack-protector-strong, -fstack-protector-all
                  add checks for writes past the end of local arrays (LLVM
                  only; -fno-stack-protector turns them off)
  -fsigned-char, -funsigned-char
                  make plain char signed (it can hold negative numbers) or
                  unsigned (it can't). By default it is unsigned on Arm
                  Linux and signed everywhere else.

Target:
  -target TRIPLE  build for TRIPLE (also --target=TRIPLE); hcc --version lists the targets.
                  The default is this computer's own target ({host}).
  -arch ARCH      on macOS, the processor to build for, which must be arm64
                  (Apple Silicon) or x86_64 (Intel). It must name the
                  processor hcc is already building for, which is your Mac's
                  own unless you choose another with -target.
  -isysroot DIR   find the C library headers under DIR/usr/include
                  (DIR/include for the Windows targets)

Warnings and messages:
  -w              hide hcc's warnings
  -Werror         treat hcc's warnings as errors (-Wno-error undoes this)
  -Wall, -W...    accept common GCC and Clang warning options and any
                  -Wno-... option; these don't change hcc's warnings
  -fno-caret-diagnostics
                  print messages without the source line and the ^ under the
                  problem

hcc's own native back-end (x86-64 Linux only):
  --backend=llvm  use LLVM (the default)
  --backend=hcc   generate machine code without LLVM; the system's cc (or
                  $HCC_CC) assembles and links
  -O0             little optimisation (the default); -O1 and -O2 do more;
                  -O3, -Os and -Oz currently work like -O2
  --own-passes=LIST
                  for testing, run exactly these optimisations; an unknown
                  name lists them all
  --roundtrip-ir  pass the IR through hcc's own native back-end's reader
                  and printer before writing or linking it
                  (x86_64-linux-gnu only; a test of the reader)

Other:
  -Wa,ARGS        pass options to the assembler (only with -c on .s and .S files)
  --time-phases   print how long each stage of compiling took, as JSON on
                  standard error (not when linking); with --backend=hcc,
                  also the back-end's stages and the slowest functions
  -v              show hcc's version and settings
  -dumpmachine    print the target
  -dumpversion    print hcc's version
  -print-...      print where hcc looks for tools and libraries
  -Wl,--version   print the linker's version
  --version       print the version, the default target and the targets
  -h, --help      show this help

Exit status: 0 success, 1 error in the program, 2 command-line error,
3 internal compiler error. The manual page is man/hcc.1 (read it with
man ./man/hcc.1), and the user guide is docs/USER_GUIDE.md.
hcc is an experiment in agentic software engineering, built in Rust.",
        host = crate::target::Target::host().name(),
    )
}

fn version_text() -> String {
    let commit = option_env!("HCC_COMMIT")
        .filter(|commit| !commit.is_empty())
        .map(|commit| format!(" (commit {commit})"))
        .unwrap_or_default();
    format!(
        "hcc {VERSION}{commit}\n\
         Haviland C Compiler: C11 (with GNU extensions) to programs, object files and LLVM IR\n\
         default target: {}\n\
         targets: x86_64-linux-gnu, aarch64-linux-gnu, arm64-apple-macos, x86_64-apple-macos, x86_64-w64-windows-gnu (Windows with MinGW-w64), x86_64-pc-windows-msvc (Windows with Visual Studio); a Mac target can end in a macOS version, such as arm64-apple-macos14\n\
         back-end: LLVM 18 or newer, through the LLVM library, or Clang if the library isn't available\n\
         hcc's own native back-end: x86-64 Linux, with --backend=hcc\n\
         licence: MIT",
        crate::target::Target::host().name()
    )
}

#[derive(Clone)]
pub(crate) struct Options {
    /// The source files (one, except with `--link`) and, with `--link`, the
    /// other files passed to clang, in command-line order.
    pub(crate) inputs: Vec<String>,
    /// Explicit `-x LANG` for each input, if given.
    pub(crate) input_langs: Vec<Option<InputLang>>,
    pub(crate) output: Option<String>,
    preprocess_only: bool,
    /// `-dM` with `-E`: dump `#define` directives instead of preprocessed text.
    dump_macros: bool,
    /// `-v`: print compiler version/target banner to stderr.
    verbose: bool,
    /// Compiler or linker probe that exits without compiling.
    probe: Option<Probe>,
    /// `--dump-tokens`, `--dump-ast`, `--dump-sema` or `--dump-ir`.
    dump: Option<crate::Stage>,
    time_phases: bool,
    pub(crate) pp: PpOptions,
    pub(crate) dialect: Dialect,
    /// `--link`: compile, then link an executable with clang.
    pub(crate) link: bool,
    /// With `--link`: the inputs and the clang options (`-O`, `-l`, `-L`,
    /// `-Wl,` and the others) together, in
    /// command-line order, because a linker reads them in order
    /// (`-Wl,--whole-archive lib.a -Wl,--no-whole-archive`).
    pub(crate) link_line: Vec<LinkArg>,
    pub(crate) sysroot: Option<PathBuf>,
    /// Print the source line and a caret under each diagnostic.
    caret: bool,
    /// `-w`: suppress hcc's own warnings.
    suppress_warnings: bool,
    /// `-Werror`: treat hcc's own warnings as errors.
    warnings_as_errors: bool,
    /// `--roundtrip-ir`: read the IR into the own back end's form and
    /// print it back before it is written or linked.
    roundtrip_ir: bool,
    /// `--backend=hcc`: generate x86-64 assembly without LLVM.
    pub(crate) own_backend: bool,
    /// `-S` (assembly) or `-c` (an object file), with either back end.
    own_output: OwnOutput,
    /// For `-c` or `-S`: the output file for each entry in `inputs`.
    unit_outputs: Vec<String>,
    /// `--llvm-driver=`: what finishes a `--link` on the LLVM path.
    pub(crate) llvm_driver: crate::link_llvm::LlvmDriver,
    /// With `--backend=hcc`: the optimisations to run, from the `-O`
    /// level or `--own-passes=LIST`.
    pub(crate) own_passes: crate::backend::opt::Passes,
    /// Extra arguments passed via `-Wa,...` for assembly inputs.
    pub(crate) asm_args: Vec<String>,
    pub(crate) codegen: CodegenOptions,
    /// `-M`, `-MM`, `-MD`, `-MMD` and the options that adjust their output.
    pub(crate) deps: crate::deps::DepOptions,
}

/// Source language selected by `-x LANG`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum InputLang {
    C,
    CppOutput,
    Assembler,
    AssemblerWithCpp,
}

impl InputLang {
    fn parse(name: &str) -> Result<Option<Self>, String> {
        match name {
            "c" => Ok(Some(Self::C)),
            "cpp-output" => Ok(Some(Self::CppOutput)),
            "assembler" => Ok(Some(Self::Assembler)),
            "assembler-with-cpp" => Ok(Some(Self::AssemblerWithCpp)),
            "none" => Ok(None),
            _ => Err(format!("-x {name}: the language must be c, cpp-output, assembler, assembler-with-cpp or none")),
        }
    }
}

/// A compiler or linker probe that prints information and exits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Probe {
    DumpMachine,
    DumpVersion,
    VersionOnly,
    PrintSearchDirs,
    PrintMultiarch,
    PrintProgName(String),
    PrintFileName(String),
    PrintLibgccFileName,
    LinkerQuery,
}

/// What `--backend=hcc` writes without `--link`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OwnOutput {
    None,
    Assembly,
    Object,
}

/// One item of the `--link` command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkArg {
    /// An input file.
    File(String),
    /// A clang option, with its separate value if it has one (`-l m`).
    Option(Vec<String>),
}

impl Options {
    fn input(&self) -> &str {
        &self.inputs[0]
    }

    /// Explicit `-x LANG` for the input at `index`, if any. The same file
    /// name can appear twice with different `-x` settings, so the language
    /// belongs to the occurrence, not to the name.
    pub(crate) fn input_lang_at(&self, index: usize) -> Option<InputLang> {
        self.input_langs.get(index).copied().flatten()
    }

    /// Index in `inputs` of the file entry at `link_index` of `link_line`.
    pub(crate) fn input_index_of_link_file(&self, link_index: usize) -> usize {
        self.link_line[..link_index]
            .iter()
            .filter(|item| matches!(item, LinkArg::File(_)))
            .count()
    }

    /// Whether `path` should be compiled as C source (honouring `-x LANG`).
    pub(crate) fn is_c_input(&self, index: usize, path: &str) -> bool {
        match self.input_lang_at(index) {
            Some(InputLang::C | InputLang::CppOutput) => true,
            Some(InputLang::Assembler | InputLang::AssemblerWithCpp) => false,
            None => crate::link::is_c_source(path),
        }
    }

    /// Whether `path` is an assembly input (`Some(false)` for `.s`,
    /// `Some(true)` for `.S`/`.sx` needing preprocessing, `None` otherwise).
    pub(crate) fn assembly_input(&self, index: usize, path: &str) -> Option<bool> {
        match self.input_lang_at(index) {
            Some(InputLang::Assembler) => return Some(false),
            Some(InputLang::AssemblerWithCpp) => return Some(true),
            Some(InputLang::C | InputLang::CppOutput) => return None,
            None => {}
        }
        match std::path::Path::new(path)
            .extension()
            .and_then(|ext| ext.to_str())
        {
            Some("s") => Some(false),
            Some("S" | "sx") => Some(true),
            _ => None,
        }
    }

    /// Whether `-S` was given.
    pub(crate) fn wants_assembly(&self) -> bool {
        self.own_output == OwnOutput::Assembly
    }
}

/// `-Wa,ARGS` reaches an assembler only with `-c` on assembly inputs, and
/// not when the LLVM library assembles Windows assembly itself. Everywhere
/// else it would be ignored, so it is refused instead.
fn unhonoured_asm_args(options: &Options) -> Option<String> {
    if options.asm_args.is_empty() {
        return None;
    }
    let only_assembly = options.probe.is_none()
        && options.own_output == OwnOutput::Object
        && !options.inputs.is_empty()
        && options
            .inputs
            .iter()
            .enumerate()
            .all(|(index, input)| options.assembly_input(index, input).is_some());
    if !only_assembly {
        return Some(
            "-Wa, passes options to the assembler, which hcc uses only with -c on assembly \
             files (.s, .S); it cannot be used with C input or other commands"
                .to_string(),
        );
    }
    let target = options.pp.target;
    let clang = std::env::var_os("HCC_CLANG").is_some();
    let library_assembles_windows = target.is_windows()
        && !options.own_backend
        && !clang
        && std::env::var_os("HCC_AS").is_none_or(|path| path.is_empty());
    if library_assembles_windows {
        return Some(
            "-Wa, cannot be passed on to the assembler hcc uses for Windows assembly; \
             set HCC_AS to an assembler that accepts these options"
                .to_string(),
        );
    }
    None
}

/// Run the compiler with the command-line `args` (`args[0]` is the program
/// name). Returns the exit status.
pub fn run(args: &[String]) -> i32 {
    let expanded = match crate::cli_flags::expand_response_files(args) {
        Ok(expanded) => expanded,
        Err(message) => {
            let _ = writeln!(io::stderr(), "hcc: error: {message}");
            return 2;
        }
    };
    let args = &expanded;
    if args.len() == 2 && (args[1] == "-h" || args[1] == "--help") {
        println!("{}", help_text());
        return 0;
    }
    if args.len() == 2 && args[1] == "--version" {
        println!("{}", version_text());
        return 0;
    }
    if args.len() == 1 {
        let _ = writeln!(
            io::stderr(),
            "{SHORT_USAGE}\nRun 'hcc --help' for the options."
        );
        return 2;
    }
    let options = match parse_args(args) {
        Ok(options) => options,
        Err(message) => {
            let _ = writeln!(
                io::stderr(),
                "hcc: error: {message}\nRun 'hcc --help' for the options."
            );
            return 2;
        }
    };
    if let Some(message) = unhonoured_asm_args(&options) {
        let _ = writeln!(
            io::stderr(),
            "hcc: error: {message}\nRun 'hcc --help' for the options."
        );
        return 2;
    }
    if options.verbose {
        let _ = writeln!(io::stderr(), "{}", version_text());
    }
    if let Some(probe) = &options.probe {
        return run_probe(&options, probe);
    }
    if options.deps.only {
        return emit_dependencies(&options);
    }
    if options.link {
        return crate::link::link(&options);
    }
    if options.own_output != OwnOutput::None {
        for (index, (input, output)) in options.inputs.iter().zip(&options.unit_outputs).enumerate()
        {
            dep_begin(&options);
            let status = compile_unit(&options, index, input, output);
            if status != 0 {
                return status;
            }
            let status = dep_end(&options, index, input);
            if status != 0 {
                return status;
            }
        }
        return 0;
    }
    let source = match read_source(options.input()) {
        Ok(text) => text,
        Err(status) => return status,
    };
    if options.preprocess_only {
        dep_begin(&options);
        let status = emit_preprocessed(&options, &source);
        if status != 0 {
            return status;
        }
        return dep_end(&options, 0, options.input());
    }
    if let Some(stage) = options.dump {
        if stage != crate::Stage::Ir {
            return emit_dump(&options, &source, stage);
        }
    }
    dep_begin(&options);
    match compile_source(&options, options.input(), &source) {
        Ok(mut compiled) => {
            let start = std::time::Instant::now();
            let status = write_to(options.output.as_deref(), &compiled.ir);
            compiled.times.write = start.elapsed();
            if options.time_phases {
                let _ = writeln!(io::stderr(), "time-phases: {}", compiled.times.to_json());
            }
            if status != 0 {
                return status;
            }
            dep_end(&options, 0, options.input())
        }
        Err(status) => status,
    }
}

fn run_probe(options: &Options, probe: &Probe) -> i32 {
    let target = options.pp.target;
    match probe {
        Probe::VersionOnly => 0,
        Probe::DumpMachine => {
            println!("{}", target.triple());
            0
        }
        Probe::DumpVersion => {
            println!("{VERSION}");
            0
        }
        Probe::PrintMultiarch => {
            match target {
                crate::target::Target::X86_64Linux => println!("x86_64-linux-gnu"),
                crate::target::Target::Aarch64Linux => println!("aarch64-linux-gnu"),
                _ => println!(),
            }
            0
        }
        Probe::PrintSearchDirs => {
            let sep = if cfg!(windows) { ";" } else { ":" };
            let programs = std::env::var("PATH").unwrap_or_default();
            let libs = probe_library_dirs(options)
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(sep);
            println!("programs: ={programs}");
            println!("libraries: ={libs}");
            0
        }
        Probe::PrintProgName(name) => {
            if let Some(found) = find_program(name) {
                println!("{}", found.display());
            } else {
                println!("{name}");
            }
            0
        }
        Probe::PrintFileName(name) => {
            if let Some(found) = find_in_dirs(&probe_library_dirs(options), name) {
                println!("{}", found.display());
            } else {
                println!("{name}");
            }
            0
        }
        Probe::PrintLibgccFileName => {
            if let Some(found) = find_in_dirs(&probe_library_dirs(options), "libgcc.a") {
                println!("{}", found.display());
            } else {
                println!("libgcc.a");
            }
            0
        }
        Probe::LinkerQuery => {
            if options.own_backend {
                crate::link_own::run_linker_query(options)
            } else {
                crate::link_llvm::run_linker_query(options)
            }
        }
    }
}

fn find_program(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        if cfg!(windows) && std::path::Path::new(name).extension().is_none() {
            let exe = dir.join(format!("{name}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

fn find_in_dirs(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    for dir in dirs {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn probe_library_dirs(options: &Options) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for item in &options.link_line {
        if let LinkArg::Option(opt) = item {
            if opt.first().map(String::as_str) == Some("-L") {
                if let Some(d) = opt.get(1) {
                    dirs.push(PathBuf::from(d));
                }
            } else if let Some(d) = opt.first().and_then(|s| s.strip_prefix("-L")) {
                if !d.is_empty() {
                    dirs.push(PathBuf::from(d));
                }
            }
        }
    }
    let multiarch = match options.pp.target {
        crate::target::Target::X86_64Linux => Some("x86_64-linux-gnu"),
        crate::target::Target::Aarch64Linux => Some("aarch64-linux-gnu"),
        _ => None,
    };
    if let Some(ma) = multiarch {
        // Check GCC runtime dir first for libgcc.a
        let gcc_base = PathBuf::from(format!("/usr/lib/gcc/{ma}"));
        if let Ok(entries) = fs::read_dir(&gcc_base) {
            let mut versions: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_dir())
                .collect();
            versions.sort();
            if let Some(latest) = versions.pop() {
                dirs.push(latest);
            }
        }
        for p in [
            format!("/lib/{ma}"),
            format!("/usr/lib/{ma}"),
            "/usr/lib64".to_string(),
            "/lib".to_string(),
            "/usr/lib".to_string(),
        ] {
            let pb = PathBuf::from(p);
            if pb.is_dir() {
                dirs.push(pb);
            }
        }
    } else if options.pp.target.is_apple() {
        if let Some(root) = &options.sysroot {
            let lib = root.join("usr/lib");
            if lib.is_dir() {
                dirs.push(lib);
            }
        }
    }
    dirs
}

/// `-c` or `-S`: compile one C or assembly input to an object file or assembly.
fn compile_unit(options: &Options, index: usize, input: &str, output: &str) -> i32 {
    if let Some(preprocess) = options.assembly_input(index, input) {
        if options.wants_assembly() {
            let source = match read_source(input) {
                Ok(text) => text,
                Err(status) => return status,
            };
            if !preprocess {
                return write_to(Some(output), &source);
            }
            let mut pp = options.pp.clone();
            pp.gnu = true;
            pp.definitions.insert(
                0,
                CliMacro::Define {
                    name: "__ASSEMBLER__".to_string(),
                    replacement: Some("1".to_string()),
                },
            );
            let display = if input == "-" { "<stdin>" } else { input };
            return match crate::pp::preprocess_assembly(&source, display, &pp) {
                Ok(text) => write_to(Some(output), &text),
                Err(diag) => {
                    let _ = writeln!(io::stderr(), "{diag}");
                    1
                }
            };
        }
        return if options.own_backend {
            crate::link_own::assemble_unit(options, input, preprocess, output)
        } else {
            crate::link_llvm::assemble_unit(options, input, preprocess, output)
        };
    }
    let source = match read_source(input) {
        Ok(text) => text,
        Err(status) => return status,
    };
    let mut compiled = match compile_source(options, input, &source) {
        Ok(compiled) => compiled,
        Err(status) => return status,
    };
    if options.time_phases && options.own_backend {
        crate::backend::phase::reset();
        crate::backend::phase::enable();
    }
    let start = std::time::Instant::now();
    let status = if options.own_backend {
        write_own(options, input, &compiled.ir, output)
    } else {
        crate::link_llvm::write_output(options, input, &compiled.ir, output)
    };
    compiled.times.write = start.elapsed();
    if options.time_phases {
        let _ = writeln!(io::stderr(), "time-phases: {}", compiled.times.to_json());
        if options.own_backend {
            let _ = writeln!(
                io::stderr(),
                "time-phases-backend: {}",
                crate::backend::phase::to_json(8)
            );
        }
    }
    status
}

/// `--backend=hcc -S` or `-c`: generate assembly from the IR and write it,
/// or assemble it into an object with the system C compiler driver.
fn write_own(options: &Options, input: &str, ir: &str, output: &str) -> i32 {
    let asm = match own_assembly(options, input, ir) {
        Ok(asm) => asm,
        Err(status) => return status,
    };
    match options.own_output {
        OwnOutput::Object => crate::backend::phase::time("assemble", || {
            crate::link_own::assemble(&asm, input, output, options.own_passes)
        }),
        _ => write_to(Some(output), &asm),
    }
}

/// The own back end's assembly for one translation unit's IR, or the
/// error printed and exit status 1.
pub(crate) fn own_assembly(options: &Options, path: &str, ir: &str) -> Result<String, i32> {
    crate::backend::compile_with(ir, options.own_passes).map_err(|message| {
        let _ = writeln!(
            io::stderr(),
            "{path}: error: hcc's own native back-end: {message}"
        );
        1
    })
}

/// Read a source file as UTF-8. On failure the message is printed and the
/// exit status returned.
fn looks_like_object_file(path: &str, bytes: &[u8]) -> bool {
    let ext_is_obj = std::path::Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("o") || ext.eq_ignore_ascii_case("obj"));
    if ext_is_obj {
        return true;
    }
    bytes.starts_with(b"\x7fELF")
        || matches!(
            bytes.get(..4),
            Some(
                b"\xfe\xed\xfa\xce"
                    | b"\xce\xfa\xed\xfe"
                    | b"\xfe\xed\xfa\xcf"
                    | b"\xcf\xfa\xed\xfe"
                    | b"\xca\xfe\xba\xbe"
                    | b"\xbe\xba\xfe\xca"
            )
        )
}

pub(crate) fn read_source(path: &str) -> Result<String, i32> {
    if path == "-" {
        use std::io::Read;
        let mut bytes = Vec::new();
        return match io::stdin().read_to_end(&mut bytes) {
            Ok(_) => String::from_utf8(bytes).map_err(|_| {
                let _ = writeln!(io::stderr(), "<stdin>: error: source is not valid UTF-8");
                1
            }),
            Err(err) => {
                let _ = writeln!(
                    io::stderr(),
                    "<stdin>: error: {err}",
                    err = crate::deps::plain_error(&err)
                );
                Err(1)
            }
        };
    }
    match fs::read(path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => Ok(text),
            Err(err) => {
                if looks_like_object_file(path, err.as_bytes()) {
                    let _ = writeln!(
                        io::stderr(),
                        "{path}: error: this is an object file, not C source"
                    );
                } else {
                    let _ = writeln!(io::stderr(), "{path}: error: source is not valid UTF-8");
                }
                Err(1)
            }
        },
        Err(err) => {
            let _ = writeln!(
                io::stderr(),
                "{path}: error: {err}",
                err = crate::deps::plain_error(&err)
            );
            Err(1)
        }
    }
}

/// Compile one translation unit and print its warnings, or print the
/// error and return the exit status.
pub(crate) fn compile_source(
    options: &Options,
    path: &str,
    source: &str,
) -> Result<crate::Output, i32> {
    match compile_and_exit_with_options(source, path, &options.pp, options.dialect, options.codegen)
    {
        Ok(mut compiled) => {
            let mut snippets = Snippets::new(path, source);
            if report_warnings(options, &mut snippets, &compiled.warnings) != 0 {
                return Err(1);
            }
            if options.roundtrip_ir {
                match crate::backend::roundtrip(&compiled.ir) {
                    Ok(ir) => compiled.ir = ir,
                    Err(message) => {
                        let _ = writeln!(
                            io::stderr(),
                            "{path}: error: hcc's own native back-end: IR {message}"
                        );
                        return Err(1);
                    }
                }
            }
            Ok(compiled)
        }
        Err(diag) => {
            let mut snippets = Snippets::new(path, source);
            report(options, &mut snippets, &diag.to_string(), &diag);
            Err(error_status(&diag))
        }
    }
}

/// The files that diagnostics point into, each read and indexed by line at
/// most once, and only when a snippet is printed: a file with many warnings
/// is not scanned again for each one.
pub(crate) struct Snippets<'a> {
    path: &'a str,
    source: &'a str,
    source_lines: Option<LineIndex>,
    /// Other files (headers), keyed by the name in the diagnostic. `None`
    /// when the file could not be read as UTF-8.
    others: std::collections::HashMap<String, Option<(String, LineIndex)>>,
}

impl<'a> Snippets<'a> {
    pub(crate) fn new(path: &'a str, source: &'a str) -> Self {
        Self {
            path,
            source,
            source_lines: None,
            others: std::collections::HashMap::new(),
        }
    }

    /// The source line `diag` points at and a caret under it (see
    /// [`caret_at`]).
    fn snippet(&mut self, diag: &crate::Diagnostic) -> Option<String> {
        if diag.filename == self.path {
            let source = self.source;
            let lines = self
                .source_lines
                .get_or_insert_with(|| LineIndex::new(source));
            return caret_at(lines.line(source, diag.line)?, diag.column);
        }
        let entry = self.others.entry(diag.filename.clone()).or_insert_with(|| {
            let text = fs::read_to_string(&diag.filename).ok()?;
            let lines = LineIndex::new(&text);
            Some((text, lines))
        });
        let (text, lines) = entry.as_ref()?;
        caret_at(lines.line(text, diag.line)?, diag.column)
    }
}

/// Print a diagnostic, then, unless `-fno-caret-diagnostics`, the source
/// line it points at and a caret under its column.
fn report(options: &Options, snippets: &mut Snippets, text: &str, diag: &crate::Diagnostic) {
    let mut stderr = io::stderr().lock();
    let _ = writeln!(stderr, "{text}");
    if !options.caret {
        return;
    }
    if let Some(snippet) = snippets.snippet(diag) {
        let _ = writeln!(stderr, "{snippet}");
    }
}

/// Print warnings unless `-w` was given. With `-Werror` (and not `-w`),
/// print each warning as an error and return 1.
fn report_warnings(
    options: &Options,
    snippets: &mut Snippets<'_>,
    warnings: &[crate::Warning],
) -> i32 {
    if options.suppress_warnings || warnings.is_empty() {
        return 0;
    }
    if options.warnings_as_errors {
        for warning in warnings {
            let text = format!("{} [-Werror]", warning.0);
            report(options, snippets, &text, &warning.0);
        }
        return 1;
    }
    for warning in warnings {
        report(options, snippets, &warning.to_string(), &warning.0);
    }
    0
}

/// Where each line of a text starts, so line `n` is found without scanning
/// the text again. Lines end at `\n`, as `str::split('\n')` splits them.
pub(crate) struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    pub(crate) fn new(text: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(
            text.bytes()
                .enumerate()
                .filter(|&(_, byte)| byte == b'\n')
                .map(|(at, _)| at + 1),
        );
        Self { starts }
    }

    /// Line `line` (1-based) of `text`, the text this index was built
    /// from, without its `\n`. `None` past the last line or for line 0.
    pub(crate) fn line<'t>(&self, text: &'t str, line: usize) -> Option<&'t str> {
        let start = *self.starts.get(line.checked_sub(1)?)?;
        let end = self.starts.get(line).map_or(text.len(), |next| next - 1);
        text.get(start..end)
    }
}

/// The source line `line` (1-based) of `text` and the caret line under it,
/// as a diagnostic prints them (see [`caret_at`]).
#[cfg(test)]
pub(crate) fn caret_snippet(text: &str, line: usize, column: usize) -> Option<String> {
    caret_at(LineIndex::new(text).line(text, line)?, column)
}

/// `source_line` (any trailing `\r` removed) and, under it, a caret at byte
/// column `column` (1-based). A tab before the column stays a tab so the
/// caret lines up, and each other character is as many spaces as the cells
/// it takes on a terminal (two for East Asian wide characters, none for
/// combining marks). `None` when the column is not in the line.
fn caret_at(source_line: &str, column: usize) -> Option<String> {
    if column == 0 {
        return None;
    }
    let source_line = source_line.trim_end_matches('\r');
    let before = source_line.get(..column - 1)?;
    let mut pad = String::new();
    for ch in before.chars() {
        if ch == '\t' {
            pad.push('\t');
        } else {
            pad.extend(std::iter::repeat_n(' ', display_width(ch)));
        }
    }
    Some(format!("{source_line}\n{pad}^"))
}

/// Terminal cells for `ch`: 0 for combining marks and zero-width
/// characters, 2 for the East Asian Wide and Fullwidth blocks (Unicode
/// Standard Annex #11) and emoji, else 1.
fn display_width(ch: char) -> usize {
    let code = ch as u32;
    let zero = matches!(code,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x0610..=0x061A
        | 0x064B..=0x065F | 0x0E31 | 0x0E34..=0x0E3A | 0x1AB0..=0x1AFF
        | 0x1DC0..=0x1DFF | 0x200B..=0x200F | 0x20D0..=0x20FF | 0xFE00..=0xFE0F
        | 0xFE20..=0xFE2F);
    if zero {
        return 0;
    }
    let wide = matches!(code,
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF | 0xA000..=0xA4CF | 0xA960..=0xA97F | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F | 0x1F900..=0x1F9FF | 0x20000..=0x2FFFD
        | 0x30000..=0x3FFFD);
    if wide {
        2
    } else {
        1
    }
}

/// Exit status for a diagnostic that stopped compilation.
fn error_status(diag: &crate::Diagnostic) -> i32 {
    if diag.is_internal() {
        crate::diag::EXIT_INTERNAL_ERROR
    } else {
        1
    }
}

fn emit_preprocessed(options: &Options, source: &str) -> i32 {
    let display = if options.input() == "-" {
        "<stdin>"
    } else {
        options.input()
    };
    // Plain assembler (`.s`, `-x assembler`) is not preprocessed: GCC and
    // Clang write nothing and succeed. Assembly with preprocessing (`.S`,
    // `-x assembler-with-cpp`) is preprocessed in assembly mode with
    // `__ASSEMBLER__` defined.
    let asm_kind = options.assembly_input(0, options.input());
    if asm_kind == Some(false) {
        return write_text(options, "");
    }
    let assembly = asm_kind == Some(true);
    let mut asm_pp;
    let pp = if assembly {
        asm_pp = options.pp.clone();
        asm_pp.gnu = true;
        asm_pp.definitions.insert(
            0,
            CliMacro::Define {
                name: "__ASSEMBLER__".to_string(),
                replacement: Some("1".to_string()),
            },
        );
        &asm_pp
    } else {
        &options.pp
    };
    let result = if options.dump_macros {
        if assembly {
            crate::pp::preprocess_dump_macros_assembly(source, display, pp)
        } else {
            crate::pp::preprocess_dump_macros(source, display, pp)
        }
    } else if assembly {
        crate::pp::preprocess_assembly(source, display, pp)
    } else {
        preprocess(source, display, pp)
    };
    match result {
        Ok(text) => write_text(options, &text),
        Err(diag) => {
            let mut snippets = Snippets::new(display, source);
            report(options, &mut snippets, &diag.to_string(), &diag);
            1
        }
    }
}

/// `--dump-STAGE`: run the frontend up to the stage and write its dump.
/// Warnings and errors are reported as in a normal compilation.
fn emit_dump(options: &Options, source: &str, stage: crate::Stage) -> i32 {
    match crate::dump_stage_with_options(
        source,
        options.input(),
        &options.pp,
        options.dialect,
        options.codegen,
        stage,
    ) {
        Ok(dumped) => {
            let mut snippets = Snippets::new(options.input(), source);
            if report_warnings(options, &mut snippets, &dumped.warnings) != 0 {
                return 1;
            }
            write_text(options, &dumped.ir)
        }
        Err(diag) => {
            let mut snippets = Snippets::new(options.input(), source);
            report(options, &mut snippets, &diag.to_string(), &diag);
            error_status(&diag)
        }
    }
}

/// Write `text` to `-o FILE`, or to standard output.
fn write_text(options: &Options, text: &str) -> i32 {
    write_to(options.output.as_deref(), text)
}

/// Write `text` to `output`, or to standard output when there is no `-o`
/// or it is `-o -`, as with other compilers. Returns the exit status.
fn write_to(output: Option<&str>, text: &str) -> i32 {
    if let Some(output) = output.filter(|path| *path != "-") {
        match fs::write(output, text) {
            Ok(()) => 0,
            Err(err) => {
                let _ = writeln!(
                    io::stderr(),
                    "{output}: error: {err}",
                    err = crate::deps::plain_error(&err)
                );
                1
            }
        }
    } else {
        let mut stdout = io::stdout().lock();
        match stdout
            .write_all(text.as_bytes())
            .and_then(|()| stdout.flush())
        {
            Ok(()) => 0,
            Err(err) => {
                let _ = writeln!(
                    io::stderr(),
                    "<stdout>: error: {err}",
                    err = crate::deps::plain_error(&err)
                );
                1
            }
        }
    }
}

/// The value after an option such as `-o`, or an error naming the option.
fn value_of(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    *index += 1;
    let value = args
        .get(*index)
        .cloned()
        .ok_or_else(|| format!("missing argument to '{flag}'"))?;
    *index += 1;
    Ok(value)
}

/// An option passed to clang with `--link`, and whether it takes the next
/// argument as its value.
fn link_option(arg: &str) -> Option<bool> {
    if matches!(
        arg,
        "-l" | "-L" | "-install_name" | "-compatibility_version" | "-current_version"
    ) {
        return Some(true);
    }
    let attached = ["-l", "-L", "-Wl,"]
        .iter()
        .any(|prefix| arg.len() > prefix.len() && arg.starts_with(prefix));
    (attached
        || is_opt_level(arg)
        || matches!(
            arg,
            "-pthread" | "-static" | "-shared" | "-dynamiclib" | "-rdynamic"
        ))
    .then_some(false)
}

/// Linker options named on a `--link` command line, including those passed
/// through to the linker with `-Wl,` (comma-separated). `-l` and `-L` values
/// are library names and directories, not options, so they are skipped.
fn linker_options(link_line: &[LinkArg]) -> Vec<&str> {
    let mut out = Vec::new();
    for item in link_line {
        let LinkArg::Option(option) = item else {
            continue;
        };
        let Some(first) = option.first() else {
            continue;
        };
        if matches!(
            first.as_str(),
            "-l" | "-L" | "-install_name" | "-compatibility_version" | "-current_version"
        ) {
            continue;
        }
        for arg in option {
            match arg.strip_prefix("-Wl,") {
                Some(rest) => out.extend(rest.split(',')),
                None => out.push(arg.as_str()),
            }
        }
    }
    out
}

/// True when the `--link` output is not a fully linked executable in which a
/// PC-relative reference to external data is safe:
/// - a shared library (`-shared`, `--shared`, `-Bshareable`, `-dynamiclib`),
///   where such a reference cannot be relocated;
/// - a relocatable link (`-r`, `-relocatable`, `--relocatable`), whose output
///   is an object that may later be linked into a shared library;
/// - a link that disables copy relocations (`-z nocopyreloc`), where a
///   PC-relative reference to data defined in a shared library fails (non-PIE)
///   or needs a text relocation (PIE);
/// - a linker response file (`@file`, including `-Wl,@file`), whose contents
///   the linker expands later and which may select any of the modes above.
///
/// `-z copyreloc` does not undo `-z nocopyreloc`: GNU ld ignores it, so any
/// `-z nocopyreloc` on the link line keeps external data on the GOT.
fn links_without_direct_external_data(link_line: &[LinkArg]) -> bool {
    let options = linker_options(link_line);
    let mut nocopyreloc = false;
    for (i, opt) in options.iter().enumerate() {
        if opt.starts_with('@') {
            return true;
        }
        if matches!(
            *opt,
            "-shared"
                | "--shared"
                | "-Bshareable"
                | "-dynamiclib"
                | "-r"
                | "-relocatable"
                | "--relocatable"
                | "-Ur"
        ) {
            return true;
        }
        if *opt == "-znocopyreloc" {
            nocopyreloc = true;
        }
        if *opt == "-z" && options.get(i + 1).copied() == Some("nocopyreloc") {
            nocopyreloc = true;
        }
    }
    nocopyreloc
}

/// `-O`, `-O0` to `-O3`, `-Os` or `-Oz`.
fn is_opt_level(arg: &str) -> bool {
    matches!(arg, "-O" | "-O0" | "-O1" | "-O2" | "-O3" | "-Os" | "-Oz")
}

pub(crate) fn parse_args(args: &[String]) -> Result<Options, String> {
    let expanded = crate::cli_flags::expand_response_files(args)?;
    let args = expanded.as_slice();
    let mut inputs = Vec::new();
    let mut input_langs: Vec<Option<InputLang>> = Vec::new();
    let mut current_lang: Option<InputLang> = None;
    let mut output = None;
    let mut preprocess_only = false;
    let mut dump_macros = false;
    let mut verbose = false;
    let mut probe: Option<Probe> = None;
    let mut dump = None;
    let mut time_phases = false;
    let mut pp = PpOptions::default();
    let mut dialect = Dialect::Gnu11;
    let mut target = crate::target::Target::build_default();
    let mut archs: Vec<String> = Vec::new();
    let mut sysroot: Option<PathBuf> = None;
    let mut explicit_link = false;
    let mut link_line = Vec::new();
    let mut caret = true;
    let mut suppress_warnings = false;
    let mut warnings_as_errors = false;
    let mut own_backend = false;
    let mut roundtrip_ir = false;
    let mut own_output = OwnOutput::None;
    let mut opt_level = 0u8;
    let mut own_passes = None;
    let mut asm_args: Vec<String> = Vec::new();
    let mut codegen = CodegenOptions::default();
    let mut deps = crate::deps::DepOptions::default();
    let mut llvm_driver = crate::link_llvm::LlvmDriver::Auto;
    let mut index = 1;
    while index < args.len() {
        let arg = &args[index];
        if output_kind(arg, &mut preprocess_only, &mut dump)? {
            index += 1;
            continue;
        }
        match arg.as_str() {
            "--time-phases" => {
                time_phases = true;
                crate::timing::enable();
            }
            "--link" => explicit_link = true,
            "--backend=llvm" => own_backend = false,
            "--backend=hcc" | "--backend=own" => own_backend = true,
            "--backend" => {
                let value = value_of(args, &mut index, "--backend")?;
                match value.as_str() {
                    "llvm" => own_backend = false,
                    "hcc" | "own" => own_backend = true,
                    _ => {
                        return Err(format!(
                            "unknown back end '{value}'; use --backend=llvm or --backend=hcc"
                        ));
                    }
                }
                continue;
            }
            "--roundtrip-ir" => roundtrip_ir = true,
            "--llvm-driver=library" => llvm_driver = crate::link_llvm::LlvmDriver::Library,
            "--llvm-driver=clang" => llvm_driver = crate::link_llvm::LlvmDriver::Clang,
            "--llvm-driver" => {
                let value = value_of(args, &mut index, "--llvm-driver")?;
                llvm_driver = match value.as_str() {
                    "library" => crate::link_llvm::LlvmDriver::Library,
                    "clang" => crate::link_llvm::LlvmDriver::Clang,
                    _ => {
                        return Err(format!(
                            "unknown LLVM driver '{value}'; use --llvm-driver=library or --llvm-driver=clang"
                        ));
                    }
                };
                continue;
            }
            _ if arg.starts_with("--llvm-driver=") => {
                return Err(format!(
                    "unknown LLVM driver '{}'; use --llvm-driver=library or --llvm-driver=clang",
                    &arg["--llvm-driver=".len()..]
                ));
            }
            "--own-passes" => {
                let value = value_of(args, &mut index, "--own-passes")?;
                own_passes = Some(crate::backend::opt::Passes::parse(&value)?);
                continue;
            }
            _ if arg.starts_with("--own-passes=") => {
                own_passes = Some(crate::backend::opt::Passes::parse(
                    &arg["--own-passes=".len()..],
                )?);
            }
            "-S" | "-c" => {
                let kind = if arg == "-S" {
                    OwnOutput::Assembly
                } else {
                    OwnOutput::Object
                };
                if own_output != OwnOutput::None && own_output != kind {
                    return Err("-S and -c cannot be combined".to_string());
                }
                own_output = kind;
            }
            _ if arg.starts_with("--backend=") => {
                return Err(format!(
                    "unknown back end '{}'; use --backend=llvm or --backend=hcc",
                    &arg["--backend=".len()..]
                ));
            }
            "-fcaret-diagnostics" => caret = true,
            "-fno-caret-diagnostics" => caret = false,
            "-fgnu89-inline" | "-fno-gnu89-inline" => pp.gnu89_inline = arg == "-fgnu89-inline",
            "-trigraphs" => pp.trigraphs = true,
            "-P" | "-cpp" => {}
            "-M" | "-MM" | "-MD" | "-MMD" => {
                deps.mode = Some(if arg == "-M" || arg == "-MD" {
                    crate::deps::DepMode::All
                } else {
                    crate::deps::DepMode::User
                });
                deps.only = arg == "-M" || arg == "-MM";
            }
            "-MP" => {
                deps.phony = true;
                deps.side_option = true;
            }
            "-MF" | "-MT" | "-MQ" => {
                let value = value_of(args, &mut index, arg)?;
                deps.side_option = true;
                match arg.as_str() {
                    "-MF" => deps.output = Some(value),
                    "-MT" => deps.targets.push((value, false)),
                    _ => deps.targets.push((value, true)),
                }
                continue;
            }
            _ if arg.starts_with("-MF") || arg.starts_with("-MT") || arg.starts_with("-MQ") => {
                // Joined forms such as `-MF.deps/x.Tpo`.
                let value = arg[3..].to_string();
                deps.side_option = true;
                match &arg[..3] {
                    "-MF" => deps.output = Some(value),
                    "-MT" => deps.targets.push((value, false)),
                    _ => deps.targets.push((value, true)),
                }
            }
            "-dM" => dump_macros = true,
            "-v" => verbose = true,
            "-dumpmachine" => probe = Some(Probe::DumpMachine),
            "-dumpversion" => probe = Some(Probe::DumpVersion),
            "-print-search-dirs" | "--print-search-dirs" => probe = Some(Probe::PrintSearchDirs),
            "-print-multiarch" | "--print-multiarch" => probe = Some(Probe::PrintMultiarch),
            "-print-libgcc-file-name" | "--print-libgcc-file-name" => {
                probe = Some(Probe::PrintLibgccFileName);
            }
            "-h" | "--help" | "--version" => {
                return Err(format!("'{arg}' must be the only argument"));
            }
            "-o" => {
                output = Some(value_of(args, &mut index, "-o")?);
                continue;
            }
            "-target" | "--target" => {
                target = parse_target(&value_of(args, &mut index, arg)?)?;
                continue;
            }
            "-arch" => {
                archs.push(value_of(args, &mut index, "-arch")?);
                continue;
            }
            "-isysroot" => {
                sysroot = Some(PathBuf::from(value_of(args, &mut index, "-isysroot")?));
                continue;
            }
            _ => {
                if let Some(name) = arg
                    .strip_prefix("-print-prog-name=")
                    .or_else(|| arg.strip_prefix("--print-prog-name="))
                {
                    probe = Some(Probe::PrintProgName(name.to_string()));
                } else if let Some(name) = arg
                    .strip_prefix("-print-file-name=")
                    .or_else(|| arg.strip_prefix("--print-file-name="))
                {
                    probe = Some(Probe::PrintFileName(name.to_string()));
                } else if let Some(name) = arg.strip_prefix("-std=") {
                    dialect = Dialect::from_std(name)
                        .ok_or_else(|| format!("-std={name}: the value must be c89, c99, c11, c17, gnu89, gnu99, gnu11 or gnu17 (other common names for these, such as c18 and c90, also work)"))?;
                } else if let Some(dir) = arg.strip_prefix("-isysroot=") {
                    if dir.is_empty() {
                        return Err("missing argument to '-isysroot'".to_string());
                    }
                    sysroot = Some(PathBuf::from(dir));
                } else if crate::cli_flags::is_debug_info_flag(arg) {
                    // Accepted with no effect until Step 22.
                } else if let Some(rest) = arg.strip_prefix("-Wp,") {
                    if rest.is_empty() {
                        return Err("missing argument to '-Wp,'".to_string());
                    }
                    let parts: Vec<&str> = rest.split(',').collect();
                    let mut pi = 0;
                    while pi < parts.len() {
                        let part = parts[pi];
                        if part == "-P" {
                            // accepted
                        } else if part == "-dM" {
                            dump_macros = true;
                        } else if part == "-trigraphs" {
                            pp.trigraphs = true;
                        } else if part == "-D" {
                            pi += 1;
                            let val = parts
                                .get(pi)
                                .filter(|s| !s.is_empty())
                                .ok_or_else(|| "missing argument to '-D' in '-Wp,'".to_string())?;
                            pp.definitions.push(parse_define(val)?);
                        } else if let Some(val) = part.strip_prefix("-D") {
                            pp.definitions.push(parse_define(val)?);
                        } else if part == "-U" {
                            pi += 1;
                            let name = parts
                                .get(pi)
                                .filter(|s| !s.is_empty())
                                .ok_or_else(|| "missing argument to '-U' in '-Wp,'".to_string())?;
                            if !is_macro_name(name) {
                                return Err(format!("invalid macro name '{name}'"));
                            }
                            pp.definitions.push(CliMacro::Undef((*name).to_string()));
                        } else if let Some(name) = part.strip_prefix("-U") {
                            if !is_macro_name(name) {
                                return Err(format!("invalid macro name '{name}'"));
                            }
                            pp.definitions.push(CliMacro::Undef(name.to_string()));
                        } else if part == "-I" {
                            pi += 1;
                            let dir = parts
                                .get(pi)
                                .filter(|s| !s.is_empty())
                                .ok_or_else(|| "missing argument to '-I' in '-Wp,'".to_string())?;
                            pp.include_dirs.push(PathBuf::from(dir));
                        } else if let Some(dir) = part.strip_prefix("-I") {
                            pp.include_dirs.push(PathBuf::from(dir));
                        } else if let Some(name) = part.strip_prefix("-std=") {
                            dialect = Dialect::from_std(name)
                                .ok_or_else(|| format!("-std={name}: the value must be c89, c99, c11, c17, gnu89, gnu99, gnu11 or gnu17 (other common names for these, such as c18 and c90, also work)"))?;
                        } else {
                            return Err(format!(
                                "-Wp,{part}: after -Wp, the options must be -D, -U, -I, -std=, -P, -dM or -trigraphs"
                            ));
                        }
                        pi += 1;
                    }
                } else if let Some(rest) = arg.strip_prefix("-Wa,") {
                    if rest.is_empty() {
                        return Err("missing argument to '-Wa,'".to_string());
                    }
                    asm_args.extend(rest.split(',').filter(|s| !s.is_empty()).map(String::from));
                } else if let Some(ff) = crate::cli_flags::classify_f_flag(arg) {
                    match ff? {
                        crate::cli_flags::FFlag::Accept => {}
                        crate::cli_flags::FFlag::Visibility(vis) => codegen.visibility = Some(vis),
                        crate::cli_flags::FFlag::StackProtector(sp) => codegen.stack_protector = sp,
                        crate::cli_flags::FFlag::CharSigned(signed) => {
                            pp.char_signed = Some(signed)
                        }
                    }
                } else if let Some(wf) = crate::cli_flags::classify_warning(arg) {
                    match wf {
                        Ok(crate::cli_flags::WarningFlag::Suppress) => suppress_warnings = true,
                        Ok(crate::cli_flags::WarningFlag::ErrorOn) => warnings_as_errors = true,
                        Ok(crate::cli_flags::WarningFlag::ErrorOff) => warnings_as_errors = false,
                        Ok(crate::cli_flags::WarningFlag::Accept) => {}
                        Err(()) => return Err(format!("unknown warning option '{arg}'")),
                    }
                } else if let Some(triple) = arg
                    .strip_prefix("--target=")
                    .or_else(|| arg.strip_prefix("-target="))
                {
                    target = parse_target(triple)?;
                } else if let Some(path) = take_attached(arg, "-o", args, &mut index)? {
                    output = Some(path);
                    continue;
                } else if let Some(lang) = take_attached(arg, "-x", args, &mut index)? {
                    current_lang = InputLang::parse(&lang)?;
                    continue;
                } else if let Some(dir) = take_attached(arg, "-I", args, &mut index)? {
                    pp.include_dirs.push(PathBuf::from(dir));
                    continue;
                } else if let Some(text) = take_attached(arg, "-D", args, &mut index)? {
                    pp.definitions.push(parse_define(&text)?);
                    continue;
                } else if let Some(name) = take_attached(arg, "-U", args, &mut index)? {
                    if !is_macro_name(&name) {
                        return Err(format!("invalid macro name '{name}'"));
                    }
                    pp.definitions.push(CliMacro::Undef(name));
                    continue;
                } else if let Some(takes_value) = link_option(arg) {
                    if is_opt_level(arg) {
                        opt_level = match arg.as_str() {
                            "-O0" => 0,
                            "-O" | "-O1" => 1,
                            _ => 2,
                        };
                    }
                    if arg == "-pthread" {
                        pp.definitions.push(CliMacro::Define {
                            name: "_REENTRANT".to_string(),
                            replacement: None,
                        });
                    }
                    let mut option = vec![arg.clone()];
                    if takes_value {
                        option.push(value_of(args, &mut index, arg)?);
                    }
                    link_line.push(LinkArg::Option(option));
                    if takes_value {
                        continue;
                    }
                } else if arg != "-" && arg.starts_with('-') {
                    return Err(format!("unknown option '{arg}'"));
                } else {
                    inputs.push(arg.clone());
                    input_langs.push(current_lang);
                    link_line.push(LinkArg::File(arg.clone()));
                }
            }
        }
        index += 1;
    }
    if !archs.is_empty() {
        let expected = match target {
            crate::target::Target::Arm64Apple { .. } => Some("arm64"),
            crate::target::Target::X86_64Apple { .. } => Some("x86_64"),
            _ => None,
        };
        match expected {
            None => return Err("-arch works only when building for a Mac".to_string()),
            Some(expected) => {
                for arch in &archs {
                    if arch != expected {
                        return Err(format!(
                            "-arch must be {expected} here, because hcc is building for {}",
                            target.name()
                        ));
                    }
                }
            }
        }
    }
    if !target.is_apple() {
        for item in &link_line {
            if let LinkArg::Option(opt) = item {
                if let Some(flag) = opt.first().map(String::as_str) {
                    if matches!(
                        flag,
                        "-dynamiclib"
                            | "-install_name"
                            | "-compatibility_version"
                            | "-current_version"
                    ) {
                        return Err(format!("{flag} works only when building for a Mac"));
                    }
                }
            }
        }
    }
    let stops_early = preprocess_only || dump.is_some();
    let wants_unit = own_output != OwnOutput::None;
    if preprocess_only && dump.is_some() {
        return Err("-E and --dump-STAGE cannot be combined".to_string());
    }
    if stops_early && wants_unit {
        return Err("-S and -c cannot be combined with -E or a --dump option".to_string());
    }
    if explicit_link && wants_unit {
        return Err("--link cannot be combined with -S or -c".to_string());
    }
    if explicit_link && stops_early {
        return Err("--link cannot be combined with -E or --dump-STAGE".to_string());
    }
    let link = !stops_early && !wants_unit && !deps.only;

    if llvm_driver != crate::link_llvm::LlvmDriver::Auto {
        if own_backend {
            return Err("--llvm-driver cannot be combined with --backend=hcc".to_string());
        }
        if !link {
            return Err("--llvm-driver applies only when linking a program".to_string());
        }
    }
    if wants_unit && !own_backend && !crate::link_llvm::supported(target) {
        return Err(format!(
            "-c and -S can't build for {} on this computer; use --dump-ir to get LLVM IR instead",
            target.name()
        ));
    }
    if own_passes.is_some() && !own_backend {
        return Err("--own-passes needs --backend=hcc".to_string());
    }
    if own_backend {
        if target != crate::target::Target::X86_64Linux {
            return Err(format!(
                "--backend=hcc supports only the x86_64-linux-gnu target, not {}",
                target.name()
            ));
        }
        if roundtrip_ir {
            return Err("--roundtrip-ir cannot be combined with --backend=hcc".to_string());
        }
        if codegen.stack_protector != crate::StackProtector::None {
            return Err(
                "stack protection only works with LLVM; leave out --backend=hcc".to_string(),
            );
        }
    }
    if roundtrip_ir && target != crate::target::Target::X86_64Linux {
        return Err("--roundtrip-ir supports only the x86_64-linux-gnu target".to_string());
    }
    if probe.is_none() && inputs.is_empty() {
        let has_wl_query = link
            && link_line.iter().any(|item| {
                matches!(item, LinkArg::Option(opt) if opt.iter().any(|s| {
                    s.strip_prefix("-Wl,").is_some_and(|rest| {
                        rest.split(',').any(|flag| {
                            matches!(
                                flag,
                                "--version" | "-version" | "-v" | "-V" | "--help" | "-h" | "/?"
                            )
                        })
                    })
                }))
            });
        if has_wl_query {
            probe = Some(Probe::LinkerQuery);
        } else if verbose {
            probe = Some(Probe::VersionOnly);
        } else {
            return Err("no input file".to_string());
        }
    }
    if probe.is_some() {
        pp.target = target;
        pp.gnu = dialect.gnu();
        pp.system_dirs = crate::pp::system_dirs_for(target, sysroot.as_deref());
        return Ok(Options {
            inputs,
            input_langs,
            output,
            preprocess_only,
            dump_macros,
            verbose,
            probe,
            dump,
            time_phases,
            pp,
            dialect,
            link,
            link_line,
            sysroot,
            caret,
            suppress_warnings,
            warnings_as_errors,
            roundtrip_ir,
            own_backend,
            own_output,
            unit_outputs: Vec::new(),
            llvm_driver,
            own_passes: own_passes
                .unwrap_or_else(|| crate::backend::opt::Passes::for_level(opt_level)),
            asm_args,
            codegen,
            deps: deps.clone(),
        });
    }
    for (input, lang) in inputs.iter().zip(&input_langs) {
        if input == "-" && !stops_early && lang.is_none() {
            return Err("-E or -x required when input is from standard input".to_string());
        }
    }
    if own_output == OwnOutput::Object && output.as_deref() == Some("-") {
        return Err("-c cannot write an object file to standard output".to_string());
    }

    let mut unit_outputs = Vec::new();
    deps.explicit_output = output.clone();
    if deps.side_option && !deps.active() {
        return Err("-MF, -MT, -MQ and -MP only work with -M, -MM, -MD or -MMD".to_string());
    }
    // `-M` and `-MM` write dependencies instead of compiling or linking.
    let deps_only = deps.only;
    if deps_only && explicit_link {
        return Err("--link cannot be used with -M or -MM".to_string());
    }
    if link {
        if time_phases {
            return Err(
                "--time-phases cannot be combined with linking; use -c, -S or --dump-ir"
                    .to_string(),
            );
        }
        if output.as_deref() == Some("-") {
            return Err(
                "cannot write a program to standard output; name it with -o PROGRAM".to_string(),
            );
        }
        let out_name = if let Some(out) = output.as_deref() {
            if looks_like_llvm_ir_output(out) {
                return Err(format!(
                    "'{out}' looks like an LLVM IR file; hcc now builds a program by default; \
                     use --dump-ir to write IR, or choose another name"
                ));
            }
            out.to_string()
        } else {
            let default_name = if matches!(target, crate::target::Target::X86_64Windows { .. }) {
                "a.exe"
            } else {
                "a.out"
            };
            output = Some(default_name.to_string());
            default_name.to_string()
        };
        check_no_overwrite(&inputs, &out_name)?;
    } else if wants_unit {
        if inputs.len() > 1 && output.is_some() {
            let flag = if own_output == OwnOutput::Object {
                "-c"
            } else {
                "-S"
            };
            return Err(format!(
                "cannot specify '-o' with '{flag}' and multiple input files"
            ));
        }
        if let Some(out) = output.as_ref() {
            if out != "-" {
                check_no_overwrite(&inputs, out)?;
            }
            unit_outputs.push(out.clone());
        } else {
            for input in &inputs {
                if input == "-" {
                    // `-M`/`-MM` write no object, so standard input needs no `-o`.
                    if own_output == OwnOutput::Assembly || deps_only {
                        unit_outputs.push("-".to_string());
                        continue;
                    }
                    return Err("-c with standard input '-' requires '-o FILE'".to_string());
                }
                unit_outputs.push(default_unit_output(input, own_output)?);
            }
            for out in &unit_outputs {
                if out != "-" {
                    check_no_overwrite(&inputs, out)?;
                }
            }
        }
    } else {
        // `-E` and the dumps read the input and then write the output, so an
        // output that is the input would replace the source with the result.
        if let Some(out) = output.as_deref() {
            if out != "-" {
                check_no_overwrite(&inputs, out)?;
            }
        }
        if inputs.len() > 1 && !deps_only {
            return Err(format!(
                "more than one input file ('{}' and '{}'); -E and --dump-STAGE take one file at a time",
                inputs[0], inputs[1]
            ));
        }
    }
    append_env_include_dirs(&mut pp.include_dirs, "CPATH");
    // GCC treats C_INCLUDE_PATH like `-isystem`: searched after the `-I`
    // and CPATH folders, before the default system folders, and headers
    // found there are system headers.
    let mut system_dirs = Vec::new();
    append_env_include_dirs(&mut system_dirs, "C_INCLUDE_PATH");
    system_dirs.extend(crate::pp::system_dirs_for(target, sysroot.as_deref()));
    pp.target = target;
    pp.gnu = dialect.gnu();
    pp.system_dirs = system_dirs;
    let executable_link = link && own_backend && !links_without_direct_external_data(&link_line);
    Ok(Options {
        inputs,
        input_langs,
        output,
        preprocess_only,
        dump_macros,
        verbose,
        probe,
        dump,
        time_phases,
        pp,
        dialect,
        link,
        link_line,
        sysroot,
        caret,
        suppress_warnings,
        warnings_as_errors,
        roundtrip_ir,
        own_backend,
        own_output,
        unit_outputs,
        llvm_driver,
        own_passes: {
            let mut passes =
                own_passes.unwrap_or_else(|| crate::backend::opt::Passes::for_level(opt_level));
            // Direct `%rip` access to external data is valid in an executable,
            // including PIE, but a separately compiled object must still link
            // into a shared library. `--link -Wl,-shared` builds a shared library.
            // The flag is set only when `rip_global_o2` is enabled, so `-O0`
            // and `-O1` pass sets are unchanged by `--link`.
            if executable_link && passes.rip_global_o2 {
                passes.rip_global_executable = true;
            }
            passes
        },
        asm_args,
        codegen,
        deps,
    })
}

/// Append include directories from `CPATH` or `C_INCLUDE_PATH`.
/// Empty segments between separators mean the current directory `.`, matching GCC.
fn append_env_include_dirs(dirs: &mut Vec<PathBuf>, var: &str) {
    let Some(val) = std::env::var_os(var) else {
        return;
    };
    if val.is_empty() {
        return;
    }
    for path in std::env::split_paths(&val) {
        if path.as_os_str().is_empty() {
            dirs.push(PathBuf::from("."));
        } else {
            dirs.push(path);
        }
    }
}

fn looks_like_llvm_ir_output(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ll") || ext.eq_ignore_ascii_case("bc"))
}

/// Default output file name in the current directory for `-c` (`.o`) or `-S` (`.s`).
fn default_unit_output(input: &str, kind: OwnOutput) -> Result<String, String> {
    let ext = match kind {
        OwnOutput::Object => "o",
        OwnOutput::Assembly => "s",
        OwnOutput::None => unreachable!(),
    };
    let file_name = std::path::Path::new(input)
        .file_name()
        .ok_or_else(|| format!("cannot derive an output file name from '{input}'; use -o"))?;
    Ok(PathBuf::from(file_name)
        .with_extension(ext)
        .to_string_lossy()
        .into_owned())
}

/// Refuse an output path that names any of the input files (including via
/// symlinks or hard links).
fn check_no_overwrite(inputs: &[String], out: &str) -> Result<(), String> {
    for input in inputs {
        if same_path(input, out) {
            return Err(format!(
                "refusing to overwrite input file '{input}' with output '{out}'; \
                 use -o to choose another name"
            ));
        }
    }
    Ok(())
}

/// True when `input` and `out` name the same file (textually, via symlinks,
/// or via hard links on Unix).
fn same_path(input: &str, out: &str) -> bool {
    fn norm(p: &str) -> Vec<std::path::Component<'_>> {
        std::path::Path::new(p)
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .collect()
    }
    if norm(input) == norm(out) {
        return true;
    }
    if let (Ok(a), Ok(b)) = (fs::canonicalize(input), fs::canonicalize(out)) {
        if a == b {
            return true;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(a), Ok(b)) = (fs::metadata(input), fs::metadata(out)) {
            if a.dev() == b.dev() && a.ino() == b.ino() {
                return true;
            }
        }
    }
    false
}

/// `-E`, `--dump-pp` and `--dump-STAGE`: what to write instead of linking.
/// `Ok(false)` when `arg` is none of them.
fn output_kind(
    arg: &str,
    preprocess_only: &mut bool,
    dump: &mut Option<crate::Stage>,
) -> Result<bool, String> {
    if arg == "-E" || arg == "--dump-pp" {
        *preprocess_only = true;
        return Ok(true);
    }
    let Some(stage) = dump_flag(arg) else {
        return Ok(false);
    };
    if dump.is_some_and(|seen| seen != stage) {
        return Err("only one --dump-STAGE option may be given".to_string());
    }
    *dump = Some(stage);
    Ok(true)
}

fn dump_flag(arg: &str) -> Option<crate::Stage> {
    Some(match arg {
        "--dump-tokens" => crate::Stage::Tokens,
        "--dump-ast" => crate::Stage::Ast,
        "--dump-sema" => crate::Stage::Sema,
        "--dump-ir" => crate::Stage::Ir,
        _ => return None,
    })
}

fn parse_target(triple: &str) -> Result<crate::target::Target, String> {
    crate::target::Target::parse(triple)
        .ok_or_else(|| format!("--target={triple}: the target must be x86_64-linux-gnu, aarch64-linux-gnu, arm64-apple-macos, x86_64-apple-macos, x86_64-w64-windows-gnu (Windows with MinGW-w64) or x86_64-pc-windows-msvc (Windows with Visual Studio). A Mac target can end in a macOS version, such as arm64-apple-macos14."))
}

/// `-I dir` and `-Idir` are both accepted. The returned string is the payload
/// and `index` points at the next argument.
fn take_attached(
    arg: &str,
    flag: &str,
    args: &[String],
    index: &mut usize,
) -> Result<Option<String>, String> {
    if arg == flag {
        *index += 1;
        let Some(value) = args.get(*index) else {
            return Err(format!("missing argument to '{flag}'"));
        };
        *index += 1;
        return Ok(Some(value.clone()));
    }
    if let Some(rest) = arg.strip_prefix(flag) {
        if !rest.is_empty() {
            *index += 1;
            return Ok(Some(rest.to_string()));
        }
    }
    Ok(None)
}

fn parse_define(text: &str) -> Result<CliMacro, String> {
    let name_len = text
        .bytes()
        .position(|byte| !(byte.is_ascii_alphanumeric() || byte == b'_'))
        .unwrap_or(text.len());
    let mut name_len = name_len;
    if !is_macro_name(&text[..name_len]) {
        return Err(format!("invalid macro name '{text}'"));
    }
    // GCC's `-D 'NAME(args...)=definition'` form: a function-like macro.
    if text.as_bytes().get(name_len) == Some(&b'(') {
        let close = text[name_len..]
            .find(')')
            .ok_or_else(|| format!("invalid macro name '{text}'"))?;
        let params_ok = text[name_len + 1..name_len + close]
            .split(',')
            .map(str::trim)
            .all(|param| param.is_empty() || is_macro_name(param));
        if !params_ok {
            return Err(format!("invalid macro name '{text}'"));
        }
        name_len += close + 1;
    }
    let name = &text[..name_len];
    let replacement = if name_len == text.len() {
        None
    } else if text.as_bytes().get(name_len) == Some(&b'=') {
        Some(text[name_len + 1..].to_string())
    } else {
        return Err(format!("invalid macro name '{text}'"));
    };
    Ok(CliMacro::Define {
        name: name.to_string(),
        replacement,
    })
}

fn is_macro_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    match bytes.next() {
        Some(byte) if byte.is_ascii_alphabetic() || byte == b'_' => {}
        _ => return false,
    }
    bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') && name != "defined"
}

/// What the command does, for dependency file and target names.
fn dep_action(options: &Options) -> crate::deps::Action {
    if options.preprocess_only {
        crate::deps::Action::Preprocess
    } else if options.own_output == OwnOutput::Object {
        crate::deps::Action::Object
    } else if options.own_output == OwnOutput::Assembly {
        crate::deps::Action::Assembly
    } else {
        crate::deps::Action::Link
    }
}

/// The rule for input `index`, from the headers recorded for it.
fn dep_rule(options: &Options, index: usize, input: &str) -> String {
    let includes = crate::deps::take_recording();
    let action = dep_action(options);
    let target = crate::deps::default_target(
        action,
        input,
        options.deps.explicit_output.as_deref(),
        options.inputs.len(),
    );
    let _ = index;
    crate::deps::format_rule(&options.deps, &target, input, &includes)
}

/// Where `-MD`/`-MMD` writes the rule for `input`.
fn dep_file(options: &Options, input: &str) -> Option<String> {
    if let Some(path) = &options.deps.output {
        return Some(path.clone());
    }
    Some(crate::deps::default_dep_file(
        dep_action(options),
        input,
        options.deps.explicit_output.as_deref(),
        options.inputs.len(),
    ))
}

fn dep_error(message: String) -> i32 {
    let _ = writeln!(io::stderr(), "hcc: error: {message}");
    1
}

/// The file this command writes for input `index`, if it writes one.
fn compiled_output(options: &Options, index: usize) -> Option<String> {
    if options.own_output != OwnOutput::None {
        return options.unit_outputs.get(index).cloned();
    }
    if options.link {
        return options.output.clone();
    }
    options.output.clone()
}

/// Whether `path` is an object file, archive or shared library rather
/// than source.
fn is_linker_input(path: &str) -> bool {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("");
    if ext.eq_ignore_ascii_case("o")
        || ext.eq_ignore_ascii_case("obj")
        || ext == "a"
        || ext == "so"
        || ext == "dylib"
        || ext == "lib"
    {
        return true;
    }
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    looks_like_object_file(path, &bytes) || bytes.starts_with(b"!<arch>\n")
}

/// Start recording headers for the next input when `-MD`/`-MMD` is on.
pub(crate) fn dep_begin(options: &Options) {
    if options.deps.active() && !options.deps.only {
        crate::deps::start_recording();
    }
}

/// After input `index` succeeded with `-MD`/`-MMD`, write its rule.
/// Plain assembler input (`.s`) is not preprocessed and gets no rule.
pub(crate) fn dep_end(options: &Options, index: usize, input: &str) -> i32 {
    if !options.deps.active() || options.deps.only {
        return 0;
    }
    if options.assembly_input(index, input) == Some(false) {
        crate::deps::take_recording();
        return 0;
    }
    let rule = dep_rule(options, index, input);
    let file = dep_file(options, input);
    // A dependency file that is the compiled output itself would replace
    // it. GCC and Clang write the dependency file first in this case, so
    // the output stays and the dependency file is lost; do the same.
    if let Some(path) = file.as_deref() {
        if path != "-" {
            if let Some(out) = compiled_output(options, index) {
                if out != "-" && same_path(&out, path) {
                    return 0;
                }
            }
        }
    }
    match crate::deps::write_deps(file.as_deref(), &rule, false) {
        Ok(()) => 0,
        Err(message) => dep_error(message),
    }
}

/// `-M`/`-MM`: preprocess each input only to find its headers, and write
/// the rules to `-MF`, or to `-o`, or to standard output.
fn emit_dependencies(options: &Options) -> i32 {
    let destination = options
        .deps
        .output
        .clone()
        .or_else(|| options.deps.explicit_output.clone());
    let mut text = String::new();
    for (index, input) in options.inputs.iter().enumerate() {
        if options.assembly_input(index, input) == Some(false) {
            continue;
        }
        // Objects, archives and other linker inputs are not preprocessed,
        // so they get no rule, as with GCC and Clang.
        if input != "-" && is_linker_input(input) {
            continue;
        }
        let source = match read_source(input) {
            Ok(text) => text,
            Err(status) => return status,
        };
        let display = if input == "-" { "<stdin>" } else { input };
        crate::deps::start_recording();
        let result = if options.assembly_input(index, input) == Some(true) {
            let mut pp = options.pp.clone();
            pp.gnu = true;
            pp.definitions.insert(
                0,
                CliMacro::Define {
                    name: "__ASSEMBLER__".to_string(),
                    replacement: Some("1".to_string()),
                },
            );
            crate::pp::preprocess_assembly(&source, display, &pp)
        } else {
            preprocess(&source, display, &options.pp)
        };
        if let Err(diag) = result {
            crate::deps::take_recording();
            let mut snippets = Snippets::new(display, &source);
            report(options, &mut snippets, &diag.to_string(), &diag);
            return 1;
        }
        let includes = crate::deps::take_recording();
        let target = crate::deps::default_target(crate::deps::Action::Object, input, None, 1);
        text.push_str(&crate::deps::format_rule(
            &options.deps,
            &target,
            input,
            &includes,
        ));
    }
    if let Some(path) = destination.as_deref() {
        if path != "-" {
            if let Err(message) = check_no_overwrite(&options.inputs, path) {
                return dep_error(message);
            }
        }
    }
    match crate::deps::write_deps(destination.as_deref(), &text, false) {
        Ok(()) => 0,
        Err(message) => dep_error(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_paths() -> (std::path::PathBuf, std::path::PathBuf) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        (
            dir.join(format!("cc-drv-{pid}-{id}.c")),
            dir.join(format!("cc-drv-{pid}-{id}.ll")),
        )
    }

    #[test]
    fn cli_usage_success_and_error() {
        assert_eq!(run(&["hcc".into()]), 2);
        assert_eq!(run(&["hcc".into(), "--help".into()]), 0);

        let (src, out) = temp_paths();
        std::fs::write(&src, "int main(void) { return 42; }\n").unwrap();
        assert_eq!(
            run(&[
                "hcc".into(),
                "-std=c11".into(),
                "--dump-ir".into(),
                src.display().to_string(),
                "-o".into(),
                out.display().to_string(),
            ]),
            0
        );
        assert!(std::fs::read_to_string(&out)
            .unwrap()
            .contains("ret i32 42"));

        let bad = src.with_extension("bad.c");
        let bad_out = out.with_extension("bad.ll");
        std::fs::write(&bad, "int main(void) { return; }\n").unwrap();
        let _ = std::fs::remove_file(&bad_out);
        assert_eq!(
            run(&[
                "hcc".into(),
                "-std=c11".into(),
                "--dump-ir".into(),
                bad.display().to_string(),
                "-o".into(),
                bad_out.display().to_string(),
            ]),
            1
        );
        assert!(!bad_out.exists());
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(&bad);
    }

    #[test]
    fn dump_options_parse_and_conflict() {
        let args = |list: &[&str]| -> Vec<String> {
            std::iter::once("hcc")
                .chain(list.iter().copied())
                .map(String::from)
                .collect()
        };
        for (flag, stage) in [
            ("--dump-tokens", crate::Stage::Tokens),
            ("--dump-ast", crate::Stage::Ast),
            ("--dump-sema", crate::Stage::Sema),
            ("--dump-ir", crate::Stage::Ir),
        ] {
            // A dump needs no -o: it goes to standard output by default.
            let options = parse_args(&args(&[flag, "a.c"])).expect("parsed");
            assert_eq!(options.dump, Some(stage));
            assert!(options.output.is_none() && !options.preprocess_only);
            // The same flag twice is fine.
            assert!(parse_args(&args(&[flag, flag, "a.c"])).is_ok());
        }
        assert!(
            parse_args(&args(&["--dump-pp", "a.c"]))
                .expect("parsed")
                .preprocess_only
        );
        let err = parse_args(&args(&["--dump-ast", "--dump-sema", "a.c"]))
            .err()
            .expect("two stages");
        assert!(err.contains("only one"), "{err}");
        let err = parse_args(&args(&["-E", "--dump-ir", "a.c"]))
            .err()
            .expect("-E and a dump");
        assert!(err.contains("cannot be combined"), "{err}");
        assert!(parse_args(&args(&["--dump-everything", "a.c"])).is_err());
    }

    #[test]
    fn dumps_stop_after_their_stage() {
        let (src, out) = temp_paths();
        // Parses, but semantic analysis rejects the undeclared name.
        std::fs::write(&src, "int main(void) { return missing; }\n").unwrap();
        let path = src.display().to_string();
        let dumped = out.with_extension("dump");
        let dump = |flag: &str| {
            let _ = std::fs::remove_file(&dumped);
            let status = run(&[
                "hcc".into(),
                "-std=c11".into(),
                flag.into(),
                path.clone(),
                "-o".into(),
                dumped.display().to_string(),
            ]);
            (status, std::fs::read_to_string(&dumped).unwrap_or_default())
        };
        let (status, tokens) = dump("--dump-tokens");
        assert_eq!(status, 0);
        assert!(tokens.contains(":1:25 Ident 'missing'"), "{tokens}");
        let (status, ast) = dump("--dump-ast");
        assert_eq!(status, 0);
        assert!(ast.contains("var missing @1:25"), "{ast}");
        assert_eq!(dump("--dump-sema").0, 1);
        assert_eq!(dump("--dump-ir").0, 1);
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&dumped);
    }

    #[test]
    fn internal_errors_exit_with_their_own_status() {
        let ice = crate::Diagnostic::internal("a.c", 1, 1, "irgen", "lost");
        assert_eq!(error_status(&ice), crate::diag::EXIT_INTERNAL_ERROR);
        assert_eq!(crate::diag::EXIT_INTERNAL_ERROR, 3);
        assert_eq!(error_status(&crate::Diagnostic::new("a.c", 1, 1, "bad")), 1);
    }

    #[test]
    fn target_option_spellings() {
        let (src, out) = temp_paths();
        std::fs::write(&src, "int main(void) { return 0; }\n").unwrap();
        let path = src.display().to_string();
        let ll = out.display().to_string();
        for (flags, triple) in [
            (
                vec!["-target", "arm64-apple-macos"],
                "arm64-apple-macosx11.0.0",
            ),
            (
                vec!["--target", "arm64-apple-macos14"],
                "arm64-apple-macosx14.0.0",
            ),
            (
                vec!["--target=aarch64-linux-gnu"],
                "aarch64-unknown-linux-gnu",
            ),
            (vec!["-target", "x86_64-linux-gnu"], "x86_64-pc-linux-gnu"),
            (
                vec!["-target", "x86_64-apple-macos"],
                "x86_64-apple-macosx10.15.0",
            ),
            (
                vec!["--target=x86_64-apple-macos13"],
                "x86_64-apple-macosx13.0.0",
            ),
        ] {
            let mut args = vec![
                "hcc".to_string(),
                "-std=c11".to_string(),
                "--dump-ir".to_string(),
            ];
            args.extend(flags.iter().map(|flag| flag.to_string()));
            args.extend([path.clone(), "-o".to_string(), ll.clone()]);
            assert_eq!(run(&args), 0, "{flags:?}");
            let text = std::fs::read_to_string(&out).unwrap();
            assert!(
                text.contains(&format!("target triple = \"{triple}\"")),
                "{text}"
            );
        }
        let args: Vec<String> = [
            "hcc",
            "-std=c11",
            "--dump-ir",
            "-target",
            "mips-linux-gnu",
            &path,
            "-o",
            &ll,
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        assert_eq!(run(&args), 2);
        assert!(parse_target("arm64-apple-macos10.15").is_err());
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&out);
    }

    #[test]
    fn dash_e_define_and_include() {
        let (src, out) = temp_paths();
        std::fs::write(&src, "int x = NAME;\n").unwrap();
        let pre = out.with_extension("i");
        assert_eq!(
            run(&[
                "hcc".into(),
                "-std=c11".into(),
                "-DNAME=7".into(),
                "-E".into(),
                src.display().to_string(),
                "-o".into(),
                pre.display().to_string(),
            ]),
            0
        );
        let text = std::fs::read_to_string(&pre).unwrap();
        assert!(text.contains("int x = 7;"), "{text}");

        let header_dir = out.parent().unwrap().join(format!(
            "cc-inc-{}",
            src.file_name().unwrap().to_string_lossy()
        ));
        let _ = std::fs::remove_dir_all(&header_dir);
        std::fs::create_dir_all(&header_dir).unwrap();
        std::fs::write(header_dir.join("one.h"), "int from_i = 4;\n").unwrap();
        std::fs::write(&src, "#include <one.h>\n").unwrap();
        let included = pre.with_extension("inc.i");
        assert_eq!(
            run(&[
                "hcc".into(),
                "-std=c11".into(),
                format!("-I{}", header_dir.display()),
                "-E".into(),
                src.display().to_string(),
                "-o".into(),
                included.display().to_string(),
            ]),
            0
        );
        let included_text = std::fs::read_to_string(&included).unwrap();
        assert!(included_text.contains("int from_i = 4;"), "{included_text}");
        let _ = std::fs::remove_file(&included);
        let _ = std::fs::remove_dir_all(&header_dir);
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&pre);
    }

    #[test]
    fn apple_limits_h_reads_the_sdk_limits_first() {
        // The macOS SDK's <machine/limits.h> spells CHAR_MAX as 127. Before
        // the compiler's <limits.h> pulled the SDK's in first, a program that
        // reached both saw two different CHAR_MAX definitions and failed
        // (SQLite on Intel macOS).
        let (src, out) = temp_paths();
        let sdk = out.with_extension("sdk");
        let _ = std::fs::remove_dir_all(&sdk);
        let machine = sdk.join("usr/include/machine");
        std::fs::create_dir_all(&machine).unwrap();
        std::fs::write(
            sdk.join("usr/include/limits.h"),
            "#include <machine/limits.h>\n#define PATH_FROM_SDK 1\n",
        )
        .unwrap();
        std::fs::write(
            machine.join("limits.h"),
            "#ifndef MACHINE_LIMITS\n#define MACHINE_LIMITS\n#define CHAR_MAX 127\n\
             #define MB_LEN_MAX 6\n#define INT_MAX 0x7fffffff\n#endif\n",
        )
        .unwrap();
        std::fs::write(
            &src,
            "#include <limits.h>\n#include <machine/limits.h>\n\
             int v[] = { CHAR_MAX, MB_LEN_MAX, INT_MAX, PATH_FROM_SDK };\n",
        )
        .unwrap();
        let pre = out.with_extension("lim.i");
        for target in ["x86_64-apple-macos", "arm64-apple-macos"] {
            assert_eq!(
                run(&[
                    "hcc".into(),
                    "-std=c11".into(),
                    "-target".into(),
                    target.into(),
                    "-isysroot".into(),
                    sdk.display().to_string(),
                    "-E".into(),
                    src.display().to_string(),
                    "-o".into(),
                    pre.display().to_string(),
                ]),
                0,
                "{target}"
            );
            let text = std::fs::read_to_string(&pre).unwrap();
            assert!(
                text.contains("{ 127, 6, 2147483647, 1 }"),
                "{target}: {text}"
            );
        }
        // An SDK without <limits.h>: the compiler's own definitions stand
        // alone, with its MB_LEN_MAX.
        std::fs::remove_file(sdk.join("usr/include/limits.h")).unwrap();
        std::fs::write(
            &src,
            "#include <limits.h>\nint w[] = { CHAR_MAX, MB_LEN_MAX, INT_MAX };\n",
        )
        .unwrap();
        for target in ["x86_64-apple-macos", "arm64-apple-macos"] {
            assert_eq!(
                run(&[
                    "hcc".into(),
                    "-std=c11".into(),
                    "-target".into(),
                    target.into(),
                    "-isysroot".into(),
                    sdk.display().to_string(),
                    "-E".into(),
                    src.display().to_string(),
                    "-o".into(),
                    pre.display().to_string(),
                ]),
                0,
                "{target}"
            );
            let text = std::fs::read_to_string(&pre).unwrap();
            assert!(text.contains("{ 127, 16, 2147483647 }"), "{target}: {text}");
        }
        let _ = std::fs::remove_dir_all(&sdk);
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&pre);
    }

    #[test]
    fn std_flag_selects_dialect() {
        let (src, out) = temp_paths();
        std::fs::write(
            &src,
            "int f(void);\nint main(void) { void *v = 0; return v == f; }\n",
        )
        .unwrap();
        let compile = |flags: &[&str]| {
            let _ = std::fs::remove_file(&out);
            let mut args: Vec<String> = vec!["hcc".into(), "--dump-ir".into()];
            args.extend(flags.iter().map(|flag| flag.to_string()));
            args.extend([
                src.display().to_string(),
                "-o".into(),
                out.display().to_string(),
            ]);
            run(&args)
        };
        // GNU11 is the driver default; strict C11 can be selected with -std=c11.
        assert_eq!(compile(&[]), 0);
        assert!(out.exists());
        assert_eq!(compile(&["-std=c11"]), 1);
        assert!(!out.exists());
        // Older strict standards map to C11; gnu forms map to GNU11.
        assert_eq!(compile(&["-std=c99"]), 1);
        assert_eq!(compile(&["-std=c89"]), 1);
        assert_eq!(compile(&["-std=c17"]), 1);
        assert_eq!(compile(&["-std=gnu11"]), 0);
        assert_eq!(compile(&["-std=gnu99"]), 0);
        assert_eq!(compile(&["-std=gnu17"]), 0);
        // The last -std wins, as with other drivers.
        assert_eq!(compile(&["-std=gnu11", "-std=c11"]), 1);
        assert_eq!(compile(&["-std=c11", "-std=gnu17"]), 0);
        // C23 and unknown values are rejected.
        assert_eq!(compile(&["-std=c23"]), 2);
        assert_eq!(compile(&["-std=c2x"]), 2);
        assert_eq!(compile(&["-std=gnu23"]), 2);
        assert_eq!(compile(&["-std="]), 2);
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&out);
    }

    fn argv(list: &[&str]) -> Vec<String> {
        std::iter::once("hcc")
            .chain(list.iter().copied())
            .map(String::from)
            .collect()
    }

    #[test]
    fn version_and_help() {
        assert_eq!(run(&argv(&["--version"])), 0);
        assert_eq!(run(&argv(&["-h"])), 0);
        assert!(version_text().starts_with(&format!("hcc {VERSION}")));
        assert!(version_text().contains(crate::target::Target::host().name()));
        let help = help_text();
        assert!(help.contains(&format!(
            "  -target TRIPLE  build for TRIPLE (also --target=TRIPLE); hcc --version lists the targets.\n                  The default is this computer's own target ({}).\n",
            crate::target::Target::host().name()
        )));
        for flag in [
            "--link",
            "-fno-caret-diagnostics",
            "--version",
            "-std=gnu11",
            "-O2",
        ] {
            assert!(help.contains(flag), "{flag}");
        }
        // --version and --help stand alone.
        let err = parse_args(&argv(&["--version", "a.c"]))
            .err()
            .expect("rejected");
        assert!(err.contains("only argument"), "{err}");
    }

    #[test]
    fn command_line_errors_say_what_is_wrong() {
        let err = |list: &[&str]| parse_args(&argv(list)).err().expect("rejected");
        assert_eq!(err(&["-o", "a.ll"]), "no input file");
        assert_eq!(err(&["-frobnicate", "a.c"]), "unknown option '-frobnicate'");
        assert_eq!(err(&["a.c", "-o"]), "missing argument to '-o'");
        assert_eq!(err(&["a.c", "-I"]), "missing argument to '-I'");
        assert!(err(&["--dump-ir", "a.c", "b.c"]).contains("more than one input file"));
        assert!(err(&["-E", "a.c", "b.c"]).contains("more than one input file"));
        assert!(err(&["a.c", "-o", "a.ll"]).contains("--dump-ir"));
        assert!(err(&["a.c", "-o", "a.bc"]).contains("--dump-ir"));
        assert!(err(&["--link", "a.c", "-o", "a.ll"]).contains("--dump-ir"));
        assert!(err(&["--link", "-E", "a.c", "-o", "a"]).contains("cannot be combined"));
        assert!(err(&["--link", "a.c", "-o", "-"]).contains("standard output"));
        assert!(err(&["a.c", "-o", "-"]).contains("standard output"));
        assert!(err(&["--link", "--time-phases", "a.c", "-o", "a"])
            .contains("--time-phases cannot be combined with linking"));
        assert!(err(&["--time-phases", "a.c", "-o", "a"])
            .contains("--time-phases cannot be combined with linking"));
        assert!(err(&["-target", "mips-linux-gnu", "a.c", "-o", "a"])
            .contains("x86_64-pc-windows-msvc"));
        // A bare run prints the short usage.
        assert_eq!(run(&argv(&[])), 2);
    }

    #[test]
    fn default_cc_behaviour_and_names() {
        let err = |list: &[&str]| parse_args(&argv(list)).err().expect("rejected");
        let ok = |list: &[&str]| parse_args(&argv(list)).expect("parsed");

        // Link by default, a.out on non-Windows and a.exe on Windows targets.
        let unix = ok(&["--target=x86_64-linux-gnu", "a.c"]);
        assert!(unix.link);
        assert_eq!(unix.output.as_deref(), Some("a.out"));
        let win_msvc = ok(&["--target=x86_64-pc-windows-msvc", "a.c"]);
        assert!(win_msvc.link);
        assert_eq!(win_msvc.output.as_deref(), Some("a.exe"));
        let win_gnu = ok(&["--target=x86_64-w64-windows-gnu", "a.c"]);
        assert!(win_gnu.link);
        assert_eq!(win_gnu.output.as_deref(), Some("a.exe"));
        // --link without -o also gets the default name.
        let explicit = ok(&["--target=x86_64-linux-gnu", "--link", "a.c"]);
        assert!(explicit.link);
        assert_eq!(explicit.output.as_deref(), Some("a.out"));
        // -oFILE attached form works.
        assert_eq!(ok(&["a.c", "-oprog"]).output.as_deref(), Some("prog"));
        // Multiple inputs and object linking work without --link.
        let multi = ok(&["a.c", "b.o", "-lm", "-o", "prog"]);
        assert!(multi.link);
        assert_eq!(multi.inputs, ["a.c", "b.o"]);
        // Refusal to overwrite input with default output.
        assert!(err(&["--target=x86_64-linux-gnu", "a.out"]).contains("refusing to overwrite"));

        // Default names for -c and -S on a target this host supports.
        let host_target = if cfg!(target_os = "macos") {
            "--target=arm64-apple-macos"
        } else if cfg!(windows) {
            "--target=x86_64-pc-windows-msvc"
        } else {
            "--target=x86_64-linux-gnu"
        };
        let obj = ok(&[host_target, "-c", "dir/a.c", "b.i", "foo"]);
        assert!(!obj.link);
        assert_eq!(obj.unit_outputs, ["a.o", "b.o", "foo.o"]);
        let asm = ok(&[host_target, "-S", "dir/a.c", "foo"]);
        assert!(!asm.link);
        assert_eq!(asm.unit_outputs, ["a.s", "foo.s"]);
        // -o with -c/-S and multiple inputs is rejected.
        assert!(
            err(&[host_target, "-c", "a.c", "b.c", "-o", "out.o"]).contains("cannot specify '-o'")
        );
        assert!(
            err(&[host_target, "-S", "a.c", "b.c", "-o", "out.s"]).contains("cannot specify '-o'")
        );
        // Refusal to overwrite input with default or explicit output.
        assert!(err(&[host_target, "-c", "a.o"]).contains("refusing to overwrite"));
        assert!(err(&[host_target, "-c", "./a.o"]).contains("refusing to overwrite"));
        assert!(err(&[host_target, "-S", "a.s"]).contains("refusing to overwrite"));
        assert!(err(&[host_target, "-c", "a.c", "-o", "a.c"]).contains("refusing to overwrite"));
        assert!(err(&["a.c", "-o", "a.c"]).contains("refusing to overwrite"));
        // Link options are accepted/ignored with -c; -pthread defines _REENTRANT.
        let with_pthread = ok(&[
            host_target,
            "-c",
            "-pthread",
            "-lm",
            "-L/tmp",
            "-Wl,--as-needed",
            "a.c",
        ]);
        assert!(with_pthread.pp.definitions.iter().any(|d| matches!(
            d,
            CliMacro::Define { name, replacement: None } if name == "_REENTRANT"
        )));
    }

    #[test]
    fn object_file_detection_and_version_help_text() {
        assert!(looks_like_object_file("a.o", b"\xff"));
        assert!(looks_like_object_file("a.OBJ", b"\xff"));
        assert!(looks_like_object_file("mystery", b"\x7fELF\x02\x01"));
        assert!(looks_like_object_file("mystery", b"\xcf\xfa\xed\xfe\x00"));
        assert!(!looks_like_object_file("bad.c", b"\xff\xfe\xfd\xfc"));

        let ver = version_text();
        assert!(ver.contains("C11 (with GNU extensions) to programs, object files and LLVM IR"));
        let version_lines: Vec<&str> = ver.lines().collect();
        assert_eq!(version_lines.len(), 7);
        assert!(version_lines[0].starts_with(&format!("hcc {VERSION}")));
        assert_eq!(
            version_lines[1],
            "Haviland C Compiler: C11 (with GNU extensions) to programs, object files and LLVM IR"
        );
        assert_eq!(
            version_lines[2],
            format!("default target: {}", crate::target::Target::host().name())
        );
        assert_eq!(
            &version_lines[3..],
            &[
                "targets: x86_64-linux-gnu, aarch64-linux-gnu, arm64-apple-macos, x86_64-apple-macos, x86_64-w64-windows-gnu (Windows with MinGW-w64), x86_64-pc-windows-msvc (Windows with Visual Studio); a Mac target can end in a macOS version, such as arm64-apple-macos14",
                "back-end: LLVM 18 or newer, through the LLVM library, or Clang if the library isn't available",
                "hcc's own native back-end: x86-64 Linux, with --backend=hcc",
                "licence: MIT",
            ]
        );

        let help = help_text();
        assert!(
            help.contains("hcc is an experiment in agentic software engineering, built in Rust.")
        );
        assert!(!help.contains("none\n                  or none"));
    }

    #[test]
    fn llvm_library_options() {
        use crate::link_llvm::LlvmDriver;
        let err = |list: &[&str]| parse_args(&argv(list)).err().expect("rejected");
        // Unit tests compile for x86-64 Linux by default. The LLVM library
        // path writes objects only for Linux targets on a Linux host, for
        // macOS targets on a macOS host, and for Windows targets on a
        // Windows or Linux host.
        let linux_host = cfg!(target_os = "linux");
        let macos_host = cfg!(target_os = "macos");
        let windows_host = cfg!(windows);
        let linux_objects = |list: &[&str]| {
            if linux_host {
                let options = parse_args(&argv(list)).expect("parsed");
                assert_eq!(options.own_output, OwnOutput::Object, "{list:?}");
            } else {
                assert!(err(list).contains("can't build for"), "{list:?}");
            }
        };
        linux_objects(&["-c", "-O2", "a.c", "-o", "a.o"]);
        if linux_host {
            let options = parse_args(&argv(&["-S", "a.c", "-o", "-"])).expect("parsed");
            assert!(options.wants_assembly());
        } else {
            assert!(err(&["-S", "a.c", "-o", "-"]).contains("can't build for"));
        }
        for target in ["--target=x86_64-linux-gnu", "--target=aarch64-linux-gnu"] {
            linux_objects(&[target, "-c", "a.c", "-o", "a.o"]);
        }
        let apple = ["--target=arm64-apple-macos", "-c", "a.c", "-o", "a.o"];
        if macos_host {
            assert_eq!(
                parse_args(&argv(&apple)).expect("parsed").own_output,
                OwnOutput::Object
            );
        } else {
            assert!(err(&apple).contains("can't build for arm64-apple-macos"));
        }
        for target in [
            "--target=x86_64-pc-windows-msvc",
            "--target=x86_64-w64-windows-gnu",
        ] {
            let windows = [target, "-c", "a.c", "-o", "a.o"];
            if windows_host || linux_host {
                assert_eq!(
                    parse_args(&argv(&windows)).expect("parsed").own_output,
                    OwnOutput::Object
                );
            } else {
                assert!(err(&windows).contains("can't build for"));
            }
        }
        // A target whose objects this host can write through the LLVM library.
        let host_target = if macos_host {
            "--target=arm64-apple-macos"
        } else if windows_host {
            "--target=x86_64-pc-windows-msvc"
        } else {
            "--target=x86_64-linux-gnu"
        };
        assert!(err(&[host_target, "-c", "a.c", "-o", "-"]).contains("standard output"));
        assert!(
            err(&[host_target, "-c", "--link", "a.c", "-o", "a"]).contains("cannot be combined")
        );
        assert!(err(&[host_target, "-S", "-E", "a.c"]).contains("-E or a --dump"));
        // Link options are accepted and ignored with -c.
        assert_eq!(
            parse_args(&argv(&[host_target, "-c", "-lm", "a.c", "-o", "a.o"]))
                .expect("parsed")
                .own_output,
            OwnOutput::Object
        );
        let options =
            parse_args(&argv(&["--llvm-driver=clang", "a.c", "-o", "a"])).expect("parsed");
        assert_eq!(options.llvm_driver, LlvmDriver::Clang);
        let options = parse_args(&argv(&[
            "--llvm-driver=library",
            "--link",
            "a.c",
            "-o",
            "a",
        ]))
        .expect("parsed");
        assert_eq!(options.llvm_driver, LlvmDriver::Library);
        assert!(err(&["--llvm-driver=gcc", "a.c"]).contains("unknown LLVM driver"));
        assert!(err(&["--llvm-driver=clang", "-c", host_target, "a.c"])
            .contains("applies only when linking"));
        assert!(
            err(&["--llvm-driver=clang", "--dump-ir", "a.c"]).contains("applies only when linking")
        );
        assert!(err(&[
            "--llvm-driver=clang",
            "--backend=hcc",
            "--link",
            "a.c",
            "-o",
            "a"
        ])
        .contains("--backend=hcc"));
    }

    #[test]
    fn backend_own_is_a_quiet_alias_of_backend_hcc() {
        for tail in [
            &["-S", "a.c", "-o", "a.s"][..],
            &["-c", "a.c", "-o", "a.o"],
            &["--link", "a.c", "-o", "prog"],
        ] {
            let new =
                parse_args(&argv(&[&["--backend=hcc"], tail].concat())).expect("--backend=hcc");
            let old =
                parse_args(&argv(&[&["--backend=own"], tail].concat())).expect("--backend=own");
            assert!(new.own_backend && old.own_backend, "{tail:?}");
            assert_eq!(new.own_output, old.own_output, "{tail:?}");
            assert_eq!(new.link, old.link, "{tail:?}");
        }
        // The alias still works but is not advertised.
        assert!(!help_text().contains("--backend=own"));
        assert!(help_text().contains("--backend=hcc"));
    }

    #[test]
    fn link_mode_collects_inputs_and_clang_options() {
        let options = parse_args(&argv(&[
            "--link",
            "main.c",
            "util.ll",
            "-O2",
            "-l",
            "m",
            "-lz",
            "-L",
            "/opt/lib",
            "-Wl,--as-needed",
            "-pthread",
            "-rdynamic",
            "-shared",
            "lib.a",
            "-o",
            "prog",
        ]))
        .expect("parsed");
        assert!(options.link);
        assert_eq!(options.inputs, ["main.c", "util.ll", "lib.a"]);
        let file = |name: &str| LinkArg::File(name.to_string());
        let option =
            |parts: &[&str]| LinkArg::Option(parts.iter().map(|p| p.to_string()).collect());
        assert_eq!(
            options.link_line,
            [
                file("main.c"),
                file("util.ll"),
                option(&["-O2"]),
                option(&["-l", "m"]),
                option(&["-lz"]),
                option(&["-L", "/opt/lib"]),
                option(&["-Wl,--as-needed"]),
                option(&["-pthread"]),
                option(&["-rdynamic"]),
                option(&["-shared"]),
                file("lib.a"),
            ]
        );
        assert_eq!(options.output.as_deref(), Some("prog"));
    }

    #[test]
    fn caret_under_the_column() {
        let text = "int a;\n\tint b = c;\r\nint é = d;\n";
        assert_eq!(
            caret_snippet(text, 2, 10).as_deref(),
            Some("\tint b = c;\n\t        ^")
        );
        // Columns count bytes; the caret counts terminal cells.
        assert_eq!(
            caret_snippet(text, 3, 10).as_deref(),
            Some("int é = d;\n        ^")
        );
        let wide = "/* 界 */ x;\n";
        assert_eq!(
            caret_snippet(wide, 1, 11).as_deref(),
            Some("/* 界 */ x;\n         ^")
        );
        let combining = "/* e\u{301} */ y;\n";
        assert_eq!(
            caret_snippet(combining, 1, 11).as_deref(),
            Some("/* e\u{301} */ y;\n        ^")
        );
        assert_eq!(
            caret_snippet(text, 1, 7).as_deref(),
            Some("int a;\n      ^")
        );
        assert!(caret_snippet(text, 0, 1).is_none());
        assert!(caret_snippet(text, 9, 1).is_none());
        assert!(caret_snippet(text, 1, 40).is_none());
    }

    #[test]
    fn line_index_finds_the_lines_split_finds() {
        let texts = [
            "",
            "\n",
            "\n\n",
            "one",
            "one\n",
            "one\ntwo",
            "one\r\ntwo\r\n",
            "a\n\nb\n\n",
            "é\n界\n\te\u{301}",
        ];
        for text in texts {
            let index = LineIndex::new(text);
            for line in 0usize..8 {
                let expected = line.checked_sub(1).and_then(|n| text.split('\n').nth(n));
                assert_eq!(index.line(text, line), expected, "{text:?} line {line}");
            }
        }
    }

    #[test]
    fn snippets_index_each_file_once_and_read_headers() {
        let dir = std::env::temp_dir().join(format!("hcc-snippets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let header = dir.join("h.h");
        fs::write(&header, "int h;\r\n  int bad = x;").unwrap();
        let header = header.to_string_lossy().into_owned();
        let source = "int a;\nint b = y;";
        let mut snippets = Snippets::new("t.c", source);
        let at = |file: &str, line, column| crate::Diagnostic::new(file, line, column, "m");
        assert_eq!(
            snippets.snippet(&at("t.c", 2, 9)).as_deref(),
            Some("int b = y;\n        ^")
        );
        assert_eq!(
            snippets.snippet(&at("t.c", 1, 1)).as_deref(),
            Some("int a;\n^")
        );
        assert!(snippets.snippet(&at("t.c", 3, 1)).is_none());
        // A header is read once; a later change on disk is not seen.
        assert_eq!(
            snippets.snippet(&at(&header, 2, 13)).as_deref(),
            Some("  int bad = x;\n            ^")
        );
        fs::write(&header, "changed\n").unwrap();
        assert_eq!(
            snippets.snippet(&at(&header, 1, 1)).as_deref(),
            Some("int h;\n^")
        );
        assert_eq!(snippets.others.len(), 1);
        // A file that cannot be read has no snippet.
        assert!(snippets.snippet(&at("missing.h", 1, 1)).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Whether `clang` can be the backend: it compiles a known-good module
    /// with opaque pointers (LLVM 15 and later). An older Clang, or none,
    /// skips the `--link` test rather than failing it.
    fn clang_reads_opaque_pointer_ir(clang: &str, dir: &std::path::Path) -> bool {
        let probe = dir.with_extension("probe.ll");
        let object = dir.with_extension("probe.o");
        std::fs::write(
            &probe,
            "define ptr @f(ptr %p) {\n  store ptr null, ptr %p\n  ret ptr %p\n}\n",
        )
        .unwrap();
        let ok = std::process::Command::new(clang)
            .args(["-w", "-c"])
            .arg(&probe)
            .arg("-o")
            .arg(&object)
            .output()
            .is_ok_and(|done| done.status.success());
        let _ = std::fs::remove_file(&probe);
        let _ = std::fs::remove_file(&object);
        ok
    }

    /// `--link` end to end, when Clang is installed: a program from a C
    /// file and an IR file, and a `<threads.h>` program.
    #[test]
    fn link_builds_and_runs_programs() {
        if crate::target::Target::host() != crate::target::Target::X86_64Linux {
            return;
        }
        let clang = std::env::var("HCC_CLANG").unwrap_or_else(|_| "clang".to_string());
        let (src, out) = temp_paths();
        if !clang_reads_opaque_pointer_ir(&clang, &out) {
            eprintln!("skipped: {clang} cannot compile opaque-pointer IR");
            return;
        }
        let helper = out.with_extension("helper.c");
        let helper_ll = out.with_extension("helper.ll");
        let program = out.with_extension("prog");
        std::fs::write(&helper, "int twice(int x) { return 2 * x; }\n").unwrap();
        assert_eq!(
            run(&argv(&[
                "-std=c11",
                "--dump-ir",
                &helper.display().to_string(),
                "-o",
                &helper_ll.display().to_string()
            ])),
            0
        );
        std::fs::write(
            &src,
            "#include <threads.h>\nint twice(int);\nstatic int hits;\n\
             static int body(void *arg) { hits = twice(*(int *)arg); return 0; }\n\
             int main(void) { int v = 21; thrd_t t;\n\
             if (thrd_create(&t, body, &v) != thrd_success) return 1;\n\
             thrd_join(t, 0); return hits; }\n",
        )
        .unwrap();
        assert_eq!(
            run(&argv(&[
                "-std=c11",
                "--link",
                &src.display().to_string(),
                &helper_ll.display().to_string(),
                "-O1",
                "-o",
                &program.display().to_string(),
            ])),
            0
        );
        let status = std::process::Command::new(&program).status().unwrap();
        assert_eq!(status.code(), Some(42));
        for path in [&src, &helper, &helper_ll, &program] {
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn trigraphs_flag_in_gnu_mode() {
        let (src, out) = temp_paths();
        // `??!` is `|` only when trigraphs are replaced; otherwise the
        // program is a syntax error.
        std::fs::write(&src, "int main(void) { return 0 ??! 0; }\n").unwrap();
        let compile = |flags: &[&str]| {
            let mut args: Vec<String> = vec!["hcc".into(), "--dump-ir".into()];
            args.extend(flags.iter().map(|flag| flag.to_string()));
            args.extend([
                src.display().to_string(),
                "-o".into(),
                out.display().to_string(),
            ]);
            run(&args)
        };
        assert_eq!(compile(&["-std=c11"]), 0);
        assert_eq!(compile(&[]), 1);
        assert_eq!(compile(&["-std=gnu11"]), 1);
        assert_eq!(compile(&["-std=gnu11", "-trigraphs"]), 0);
        assert_eq!(compile(&["-trigraphs", "-std=gnu11"]), 0);
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&out);
    }

    #[test]
    fn dash_output_is_standard_output() {
        // `-o -` writes to standard output, as other compilers do, rather
        // than to a file named `-` in the working directory.
        let (src, _) = temp_paths();
        std::fs::write(&src, "int main(void) { return 0; }\n").unwrap();
        let path = src.display().to_string();
        let dash = std::path::Path::new("-");
        let existed = dash.exists();
        assert_eq!(run(&argv(&["-std=c11", "--dump-ir", &path, "-o", "-"])), 0);
        assert_eq!(run(&argv(&["-std=c11", "-E", &path, "-o", "-"])), 0);
        assert_eq!(
            run(&argv(&["-std=c11", "--dump-tokens", &path, "-o", "-"])),
            0
        );
        if !existed {
            assert!(!dash.exists());
        }
        let _ = std::fs::remove_file(&src);
    }

    #[test]
    fn m59_direct_external_data_only_for_plain_executable_links_at_o2() {
        use crate::backend::opt::Passes;
        let passes = |args: &[&str]| parse_args(&argv(args)).expect("parsed").own_passes;
        let base = ["--backend=hcc", "-O2", "--link", "a.c", "-o", "a"];
        let with = |extra: &[&str]| {
            let mut args = base.to_vec();
            args.extend_from_slice(extra);
            passes(&args)
        };
        assert!(with(&[]).rip_global_executable);
        assert!(with(&["-l", "m", "-Wl,-z,relro"]).rip_global_executable);
        // Objects and assembly keep GOT access for external data.
        assert!(!passes(&["--backend=hcc", "-O2", "-c", "a.c", "-o", "a.o"]).rip_global_executable);
        assert!(!passes(&["--backend=hcc", "-O2", "-S", "a.c", "-o", "a.s"]).rip_global_executable);
        // Shared-library spellings, including those passed with -Wl,.
        for shared in [
            "-shared",
            "-Wl,-shared",
            "-Wl,--shared",
            "-Wl,-Bshareable",
            "-Wl,-dynamiclib",
            "-Wl,-soname,liba.so,--shared",
        ] {
            assert!(!with(&[shared]).rip_global_executable, "{shared}");
        }
        // Links that disable copy relocations, and relocatable links.
        for opt in [
            "-Wl,-z,nocopyreloc",
            "-Wl,-znocopyreloc",
            "-Wl,-z,nocopyreloc,-z,relro",
        ] {
            assert!(!with(&[opt]).rip_global_executable, "{opt}");
        }
        // GNU ld ignores `-z copyreloc`, so nocopyreloc stays in effect.
        assert!(!with(&["-Wl,-z,nocopyreloc,-z,copyreloc"]).rip_global_executable);
        assert!(!with(&["-Wl,-zcopyreloc,-znocopyreloc"]).rip_global_executable);
        assert!(with(&["-Wl,-z,copyreloc"]).rip_global_executable);
        // Linker response files may hide the output mode.
        assert!(!with(&["-Wl,@shared.rsp"]).rip_global_executable);
        assert!(!with(&["-Wl,-z,relro,@args.rsp"]).rip_global_executable);
        assert!(!with(&["-Wl,-no-pie,-r"]).rip_global_executable);
        // A library named like an option is not an option.
        assert!(with(&["-l", "-r"]).rip_global_executable);
        // -O0 and -O1 keep exactly the pass set they had without --link.
        for level in ["-O0", "-O1"] {
            let linked = passes(&["--backend=hcc", level, "--link", "a.c", "-o", "a"]);
            let object = passes(&["--backend=hcc", level, "-c", "a.c", "-o", "a.o"]);
            assert_eq!(linked, object, "{level}");
        }
        assert_eq!(
            passes(&["--backend=hcc", "-O0", "--link", "a.c", "-o", "a"]),
            Passes::NONE
        );
        assert_eq!(
            passes(&[
                "--backend=hcc",
                "-O2",
                "--own-passes=none",
                "--link",
                "a.c",
                "-o",
                "a"
            ]),
            Passes::NONE
        );
    }

    #[test]
    fn space_spellings_and_isysroot_equals() {
        let err = |list: &[&str]| parse_args(&argv(list)).err().expect("expected error");
        let host_target = format!("-target={}", crate::target::Target::host().name());
        let opts = parse_args(&argv(&[
            "--backend",
            "hcc",
            "--own-passes",
            "o1",
            "-target",
            "x86_64-linux-gnu",
            "-S",
            "a.c",
        ]))
        .expect("parsed");
        assert!(opts.own_backend);

        let opts = parse_args(&argv(&[
            "--backend",
            "own",
            "-target",
            "x86_64-linux-gnu",
            "-S",
            "a.c",
        ]))
        .expect("parsed");
        assert!(opts.own_backend);

        let opts = parse_args(&argv(&[
            "--backend",
            "llvm",
            "--llvm-driver",
            "clang",
            "a.c",
        ]))
        .expect("parsed");
        assert!(!opts.own_backend);
        assert_eq!(opts.llvm_driver, crate::link_llvm::LlvmDriver::Clang);

        let opts = parse_args(&argv(&["--llvm-driver", "library", "a.c"])).expect("parsed");
        assert_eq!(opts.llvm_driver, crate::link_llvm::LlvmDriver::Library);

        let opts =
            parse_args(&argv(&["-isysroot=/tmp/sdk", &host_target, "-E", "a.c"])).expect("parsed");
        assert_eq!(
            opts.sysroot.as_deref(),
            Some(std::path::Path::new("/tmp/sdk"))
        );

        assert!(err(&["--backend"]).contains("missing argument"));
        assert!(err(&["--backend", "gcc", "a.c"]).contains("unknown back end"));
        assert!(err(&["--llvm-driver"]).contains("missing argument"));
        assert!(err(&["--llvm-driver", "gcc", "a.c"]).contains("unknown LLVM driver"));
        assert!(err(&["--own-passes"]).contains("missing argument"));
        assert!(err(&["-isysroot=", "a.c"]).contains("missing argument"));
    }

    #[test]
    fn warning_flags_and_debug_info_options() {
        let err = |list: &[&str]| parse_args(&argv(list)).err().expect("expected error");
        let (src, out) = temp_paths();
        // Triggers a warning in gnu11 mode (void * == function pointer).
        std::fs::write(
            &src,
            "int f(void);
int main(void) { void *v = 0; return v == f; }
",
        )
        .unwrap();
        let path = src.display().to_string();
        let out_s = out.display().to_string();

        // -g and known -W options are accepted; unknown -Wno- is accepted; unknown -W is rejected.
        assert_eq!(
            run(&argv(&[
                "--dump-ir",
                "-g",
                "-g2",
                "-gdwarf-4",
                "-Wall",
                "-Wextra",
                "-Wshadow",
                "-Wformat=2",
                "-pedantic",
                "-Wno-unused-function",
                "-Wno-not-a-real-warning",
                &path,
                "-o",
                &out_s,
            ])),
            0
        );
        assert!(err(&["-Wnot-a-real-warning", &path]).contains("unknown warning option"));
        assert!(err(&["-Werror=not-a-real-warning", &path]).contains("unknown warning option"));

        // -Werror turns hcc's warning into an error; -Wno-error turns it off; -w suppresses it.
        assert_eq!(
            run(&argv(&["--dump-ir", "-Werror", &path, "-o", &out_s])),
            1
        );
        assert_eq!(
            run(&argv(&[
                "--dump-ir",
                "-Werror",
                "-Wno-error",
                &path,
                "-o",
                &out_s
            ])),
            0
        );
        assert_eq!(
            run(&argv(&["--dump-ir", "-w", "-Werror", &path, "-o", &out_s])),
            0
        );

        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&out);
    }
    #[test]
    fn stdin_x_dm_and_p_flags() {
        // Unit tests otherwise use the Linux target on every machine.
        let host_target = format!("-target={}", crate::target::Target::host().name());
        let parse = |a: &[&str]| {
            let mut args: Vec<String> = a.iter().map(|s| s.to_string()).collect();
            if !args
                .iter()
                .any(|s| s == "-target" || s.starts_with("-target=") || s.starts_with("--target="))
            {
                args.insert(1, host_target.clone());
            }
            parse_args(&args)
        };
        let opts = parse(&["hcc", "-E", "-P", "-dM", "-"]).unwrap();
        assert!(opts.preprocess_only);
        assert!(opts.dump_macros);
        assert_eq!(opts.inputs, vec!["-"]);

        // Linking from stdin without -x fails.
        let err = parse(&["hcc", "-"]).err().unwrap();
        assert!(err.contains("-E or -x required"), "got: {err}");

        // Linking from stdin with -x c succeeds.
        let opts = parse(&["hcc", "-x", "c", "-", "-o", "prog"]).unwrap();
        assert!(opts.link);
        assert_eq!(opts.input_langs, vec![Some(InputLang::C)]);

        // Attached -xc and -xnone work; unknown language fails.
        let opts = parse(&["hcc", "-xc", "a.txt", "-xnone", "b.c"]).unwrap();
        assert_eq!(opts.input_langs, vec![Some(InputLang::C), None]);
        assert!(parse(&["hcc", "-x", "fortran", "a.f"]).is_err());

        // -c - requires -o; -S - defaults to stdout.
        assert!(parse(&["hcc", "-c", "-x", "c", "-"]).is_err());
        let opts = parse(&["hcc", "-S", "-x", "c", "-"]).unwrap();
        assert_eq!(opts.unit_outputs, vec!["-"]);
    }

    #[test]
    fn dump_macros_outputs_predefined_and_cli_macros() {
        let mut pp = PpOptions::default();
        pp.definitions.push(CliMacro::Define {
            name: "MY_FLAG".to_string(),
            replacement: Some("42".to_string()),
        });
        let out =
            crate::pp::preprocess_dump_macros("#define LOCAL(a, b) ((a) + (b))\n", "<stdin>", &pp)
                .unwrap();
        assert!(out.contains("#define __STDC__ 1\n"), "out: {out}");
        assert!(out.contains("#define MY_FLAG 42\n"), "out: {out}");
        assert!(
            out.contains("#define LOCAL(a,b) ((a) + (b))\n"),
            "out: {out}"
        );
    }
    #[test]
    fn probes_parse_without_inputs() {
        let parse = |a: &[&str]| parse_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(
            parse(&["hcc", "-dumpmachine"]).unwrap().probe,
            Some(Probe::DumpMachine)
        );
        assert_eq!(
            parse(&["hcc", "-dumpversion"]).unwrap().probe,
            Some(Probe::DumpVersion)
        );
        assert_eq!(
            parse(&["hcc", "-v"]).unwrap().probe,
            Some(Probe::VersionOnly)
        );
        assert_eq!(
            parse(&["hcc", "--print-search-dirs"]).unwrap().probe,
            Some(Probe::PrintSearchDirs)
        );
        assert_eq!(
            parse(&["hcc", "-print-multiarch"]).unwrap().probe,
            Some(Probe::PrintMultiarch)
        );
        assert_eq!(
            parse(&["hcc", "-print-prog-name=ld"]).unwrap().probe,
            Some(Probe::PrintProgName("ld".to_string()))
        );
        assert_eq!(
            parse(&["hcc", "--print-file-name=libc.so"]).unwrap().probe,
            Some(Probe::PrintFileName("libc.so".to_string()))
        );
        assert_eq!(
            parse(&["hcc", "-print-libgcc-file-name"]).unwrap().probe,
            Some(Probe::PrintLibgccFileName)
        );
        assert_eq!(
            parse(&["hcc", "-Wl,--version"]).unwrap().probe,
            Some(Probe::LinkerQuery)
        );
        assert!(parse(&["hcc", "-cpp", "-E", "-"]).is_ok());
        // Non-query -Wl, with no input files must still report 'no input file'.
        let err = parse(&["hcc", "-Wl,--as-needed"]).err().unwrap();
        assert!(err.contains("no input file"), "got: {err}");
        let err = parse(&["hcc", "-Wl,-rpath,/tmp"]).err().unwrap();
        assert!(err.contains("no input file"), "got: {err}");
    }

    #[test]
    fn wp_wa_and_response_file_options() {
        // Unit tests otherwise use the Linux target on every machine.
        let host_target = format!("-target={}", crate::target::Target::host().name());
        let parse = |a: &[&str]| {
            let mut args: Vec<String> = a.iter().map(|s| s.to_string()).collect();
            if !args
                .iter()
                .any(|s| s == "-target" || s.starts_with("-target=") || s.starts_with("--target="))
            {
                args.insert(1, host_target.clone());
            }
            parse_args(&args)
        };
        let opts = parse(&[
            "hcc",
            "-Wp,-DFOO=7,-I/inc,-U,BAR,-P",
            "-Wa,--noexecstack,-W",
            "-c",
            "a.c",
        ])
        .unwrap();
        assert_eq!(opts.asm_args, vec!["--noexecstack", "-W"]);
        assert!(opts
            .pp
            .include_dirs
            .iter()
            .any(|d| d == std::path::Path::new("/inc")));
        assert!(parse(&["hcc", "-Wp,", "a.c"]).is_err());
        assert!(parse(&["hcc", "-Wa,", "a.c"]).is_err());
        assert!(parse(&["hcc", "-Wp,-Zunknown", "a.c"]).is_err());
    }

    #[test]
    fn f_options_visibility_and_stack_protector() {
        // Unit tests otherwise use the Linux target on every machine.
        let host_target = format!("-target={}", crate::target::Target::host().name());
        let parse = |a: &[&str]| {
            let mut args: Vec<String> = a.iter().map(|s| s.to_string()).collect();
            if !args
                .iter()
                .any(|s| s == "-target" || s.starts_with("-target=") || s.starts_with("--target="))
            {
                args.insert(1, host_target.clone());
            }
            parse_args(&args)
        };
        let opts = parse(&[
            "hcc",
            "-fPIC",
            "-fwrapv",
            "-fno-strict-aliasing",
            "-fno-strict-overflow",
            "-fdiagnostics-color=always",
            "-fno-rtti",
            "-fno-exceptions",
            "-fvisibility=hidden",
            "-fvisibility=protected",
            "-fstack-protector-strong",
            "-c",
            "a.c",
        ])
        .unwrap();
        assert_eq!(opts.codegen.visibility, Some(crate::Visibility::Protected));
        assert_eq!(opts.codegen.stack_protector, crate::StackProtector::Strong);
        // -fno-stack-protector overrides an earlier -fstack-protector-strong.
        let opts = parse(&[
            "hcc",
            "-fstack-protector-strong",
            "-fno-stack-protector",
            "-c",
            "a.c",
        ])
        .unwrap();
        assert_eq!(opts.codegen.stack_protector, crate::StackProtector::None);
        // Non-PIC flags are rejected with a clear message.
        for bad in ["-fno-PIC", "-fno-pic", "-fno-PIE", "-fno-pie", "-no-pie"] {
            let err = parse(&["hcc", bad, "a.c"]).err().expect(bad);
            assert!(err.contains("isn't supported"), "{bad}: {err}");
        }
        // Own back-end rejects stack protection, allows -fno-stack-protector, -fPIC, -fvisibility.
        for sp in [
            "-fstack-protector",
            "-fstack-protector-strong",
            "-fstack-protector-all",
        ] {
            let err = parse(&[
                "hcc",
                "-target",
                "x86_64-linux-gnu",
                "--backend=hcc",
                sp,
                "-c",
                "a.c",
            ])
            .err()
            .expect(sp);
            assert!(err.contains("stack protection"), "{sp}: {err}");
        }
        assert!(parse(&[
            "hcc",
            "-target",
            "x86_64-linux-gnu",
            "--backend=hcc",
            "-fPIC",
            "-fvisibility=hidden",
            "-fstack-protector-strong",
            "-fno-stack-protector",
            "-c",
            "a.c",
        ])
        .is_ok());

        let dir = std::env::temp_dir().join(format!("hcc-rsp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let inner = dir.join("inner.rsp");
        let outer = dir.join("outer.rsp");
        let cycle = dir.join("cycle.rsp");
        std::fs::write(&inner, "-D 'MSG=hi there' \"-DFOO=1\"\n").unwrap();
        let rsp_path = |p: &std::path::Path| {
            p.display()
                .to_string()
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
        };
        std::fs::write(&outer, format!("@\"{}\" -c a.c\n", rsp_path(&inner))).unwrap();
        std::fs::write(&cycle, format!("@\"{}\"\n", rsp_path(&cycle))).unwrap();

        let outer_arg = format!("@{}", outer.display());
        let opts = parse(&["hcc", &outer_arg]).unwrap();
        assert_eq!(opts.inputs, vec!["a.c"]);
        assert!(opts.pp.definitions.len() >= 2);

        let cycle_arg = format!("@{}", cycle.display());
        assert!(parse(&["hcc", &cycle_arg]).is_err());

        let missing = dir.join("does-not-exist.rsp");
        let missing_arg = format!("@{}", missing.display());
        let opts = parse(&["hcc", "-E", &missing_arg]).unwrap();
        assert_eq!(opts.inputs, vec![missing_arg]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn char_signedness_arch_and_macos_dylib_flags() {
        let parse = |a: &[&str]| parse_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        // -funsigned-char and -fsigned-char (last wins).
        assert_eq!(
            parse(&["hcc", "--dump-ir", "a.c"]).unwrap().pp.char_signed,
            None
        );
        assert_eq!(
            parse(&["hcc", "-funsigned-char", "--dump-ir", "a.c"])
                .unwrap()
                .pp
                .char_signed,
            Some(false)
        );
        assert_eq!(
            parse(&[
                "hcc",
                "-funsigned-char",
                "-fsigned-char",
                "--dump-ir",
                "a.c"
            ])
            .unwrap()
            .pp
            .char_signed,
            Some(true)
        );

        // -arch on macOS (order-independent, repeated matching allowed, mismatch rejected).
        assert!(parse(&[
            "hcc",
            "-target",
            "arm64-apple-macos",
            "-arch",
            "arm64",
            "-arch",
            "arm64",
            "--dump-ir",
            "a.c"
        ])
        .is_ok());
        assert!(parse(&[
            "hcc",
            "-arch",
            "arm64",
            "-target",
            "arm64-apple-macos",
            "--dump-ir",
            "a.c"
        ])
        .is_ok());
        assert!(parse(&[
            "hcc",
            "-target",
            "x86_64-apple-macos",
            "-arch",
            "x86_64",
            "--dump-ir",
            "a.c"
        ])
        .is_ok());
        assert!(parse(&[
            "hcc",
            "-target",
            "arm64-apple-macos",
            "-arch",
            "x86_64",
            "--dump-ir",
            "a.c"
        ])
        .is_err());
        assert!(parse(&[
            "hcc",
            "-target",
            "x86_64-linux-gnu",
            "-arch",
            "x86_64",
            "--dump-ir",
            "a.c"
        ])
        .is_err());

        // macOS shared-library options accepted on Apple targets, rejected elsewhere.
        assert!(parse(&[
            "hcc",
            "-target",
            "arm64-apple-macos",
            "-dynamiclib",
            "-install_name",
            "/usr/lib/libz.1.dylib",
            "-compatibility_version",
            "1",
            "-current_version",
            "1.3.1",
            "a.c",
        ])
        .is_ok());
        for bad in [
            vec!["hcc", "-target", "x86_64-linux-gnu", "-dynamiclib", "a.c"],
            vec![
                "hcc",
                "-target",
                "x86_64-linux-gnu",
                "-install_name",
                "x",
                "a.c",
            ],
            vec![
                "hcc",
                "-target",
                "x86_64-linux-gnu",
                "-compatibility_version",
                "1",
                "a.c",
            ],
            vec![
                "hcc",
                "-target",
                "x86_64-linux-gnu",
                "-current_version",
                "1",
                "a.c",
            ],
        ] {
            let err = parse(&bad).err().expect("should fail on Linux");
            assert!(
                err.ends_with("works only when building for a Mac"),
                "{bad:?}: {err}"
            );
        }
    }
}
