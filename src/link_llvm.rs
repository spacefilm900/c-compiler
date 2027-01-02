//! `--link`, `-c` and `-S` through the LLVM library on x86-64 and AArch64
//! Linux (PLAN.md step 21, docs/LLVM_LIBRARY.md).
//!
//! hcc compiles each C source to IR, the LLVM library (`llvm_lib`) turns
//! the IR into an object file, and hcc then runs the system ELF linker
//! (`$HCC_LD`, else `ld`) itself, with the C library's start-up files and
//! the compiler runtime (libgcc, else compiler-rt). Assembly inputs are
//! assembled by `$HCC_AS`, else `as`. Clang is not run.
//!
//! This is the default wherever the library and the link tools are found.
//! Building for the other Linux architecture uses the cross linker,
//! assembler and libraries.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::driver::{compile_source, read_source, LinkArg, Options};
use crate::link::{
    declares_c11_threads, is_foreign_source, needs_threads_runtime, runtime_ir, threads_runtime,
    Scratch,
};
use crate::llvm_lib::{llvm, Arch, FileType, Level, Llvm};
use crate::pp::{preprocess_assembly, CliMacro};
use crate::target::Target;

/// Which driver finishes a build on the LLVM path.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum LlvmDriver {
    /// The LLVM library when it is installed and usable, else Clang.
    #[default]
    Auto,
    /// `--llvm-driver=library`: the LLVM library, or an error.
    Library,
    /// `--llvm-driver=clang`: Clang, as before step 21.
    Clang,
}

/// The architecture of a target the LLVM library path covers.
pub(crate) fn arch_of(target: Target) -> Option<Arch> {
    match target {
        Target::X86_64Linux | Target::X86_64Windows { .. } => Some(Arch::X86_64),
        Target::Aarch64Linux => Some(Arch::Aarch64),
        _ => crate::link_macho::apple_target(target).map(|(arch, _)| arch),
    }
}

/// Whether `target` is a Linux target.
fn is_linux(target: Target) -> bool {
    matches!(target, Target::X86_64Linux | Target::Aarch64Linux)
}

/// Whether this host and `target` have the LLVM library path: both Linux,
/// a macOS target on a macOS host, or a Windows target on a Windows or
/// Linux host.
pub(crate) fn supported(target: Target) -> bool {
    let host = Target::host();
    if is_linux(target) {
        return is_linux(host);
    }
    if target.is_windows() {
        return host.is_windows() || is_linux(host);
    }
    crate::link_macho::apple_target(target).is_some() && host.is_apple()
}

/// Whether `target` is built for another architecture or system than the
/// host's own.
fn is_cross(target: Target) -> bool {
    if target == Target::host() {
        return false;
    }
    // MinGW-w64 and MSVC are two toolchains of the same Windows system.
    if target.is_windows() && Target::host().is_windows() {
        return false;
    }
    // The macOS host's default target names its minimum macOS version,
    // which `-target` may spell differently for the same architecture.
    match (
        crate::link_macho::apple_target(target),
        crate::link_macho::apple_target(Target::host()),
    ) {
        (Some((arch, _)), Some((host_arch, _))) => arch != host_arch,
        _ => true,
    }
}

/// The architecture's name in Linux triples and directory names.
fn arch_name(arch: Arch) -> &'static str {
    match arch {
        Arch::X86_64 => "x86_64",
        Arch::Aarch64 => "aarch64",
    }
}

/// The default name of a binutils tool: `ld`, or `aarch64-linux-gnu-ld`
/// when building for another architecture.
fn binutil(arch: Arch, cross: bool, name: &str) -> String {
    if cross {
        format!("{}-linux-gnu-{name}", arch_name(arch))
    } else {
        name.to_string()
    }
}

/// Default assembler name. Apple's `as` assembles for either Mac
/// architecture with `-arch`, so Darwin targets never use a Linux
/// cross-assembler prefix.
fn default_assembler(arch: Arch, cross: bool, darwin: bool) -> String {
    if darwin {
        "as".to_string()
    } else {
        binutil(arch, cross, "as")
    }
}

/// The library, loaded and able to generate code for `arch`.
fn library_for(arch: Arch) -> Result<&'static Llvm, String> {
    let llvm = llvm().map_err(str::to_string)?;
    llvm.require(arch)?;
    Ok(llvm)
}

/// The library and the link tools for `--link`, when the LLVM library
/// path is to be used. `Ok(None)` means Clang; `Err` is an exit status.
pub(crate) fn choose(options: &Options) -> Result<Option<(&'static Llvm, Toolchain)>, i32> {
    let target = options.pp.target;
    let forced = match options.llvm_driver {
        LlvmDriver::Clang => return Ok(None),
        LlvmDriver::Library => true,
        LlvmDriver::Auto => {
            if !supported(target) || std::env::var_os("HCC_CLANG").is_some() {
                return Ok(None);
            }
            // A library the user named is used or reported, never skipped.
            std::env::var_os("HCC_LLVM").is_some_and(|path| !path.is_empty())
        }
    };
    let arch = match arch_of(target) {
        Some(arch) if supported(target) => arch,
        _ => {
            return Err(fail(&format!(
                "the LLVM library path supports only x86_64-linux-gnu and aarch64-linux-gnu \
                 on an x86-64 or AArch64 Linux host, macOS targets on a macOS host, and Windows \
                 x64 targets on a Windows or Linux host, not {} on {}",
                target.name(),
                Target::host().name()
            )))
        }
    };
    let cross = is_cross(target);
    let found = library_for(arch).and_then(|llvm| {
        // A cross link with assembly inputs also needs the cross assembler.
        if !forced && cross && is_linux(target) {
            let assembles = options.link_line.iter().any(|item| {
                matches!(item, LinkArg::File(input)
                    if matches!(input_kind(input), Input::Assembly | Input::PreprocessedAssembly))
            });
            let assembler = tool("HCC_AS", &default_assembler(arch, cross, false));
            if assembles && on_path(&assembler).is_none() {
                return Err(format!(
                    "cannot find the assembler '{assembler}'; install the {}-linux-gnu cross \
                     binutils, or set HCC_AS to an assembler's path",
                    arch_name(arch)
                ));
            }
        }
        let toolchain = if crate::link_macho::apple_target(target).is_some() {
            Toolchain::Darwin(crate::link_macho::Darwin::find(
                &llvm.path,
                target,
                options.sysroot.as_deref(),
            )?)
        } else if target.is_windows() {
            Toolchain::Coff(crate::link_coff::Coff::find(
                &llvm.path,
                target,
                options.sysroot.as_deref(),
            )?)
        } else {
            Toolchain::Linux(Linux::find(llvm, arch, cross)?)
        };
        Ok((llvm, toolchain))
    });
    match found {
        Ok(found) => Ok(Some(found)),
        Err(message) if forced => Err(fail(&message)),
        // A damaged release archive is reported, as a named library is.
        Err(message) if llvm().is_err() && crate::llvm_lib::bundled_library().is_some() => {
            Err(fail(&message))
        }
        Err(message) => {
            // Without Clang either, the library's reason is the useful one.
            if on_path("clang").is_none() {
                Err(fail(&message))
            } else {
                Ok(None)
            }
        }
    }
}

fn fail(message: &str) -> i32 {
    let _ = writeln!(io::stderr(), "hcc: error: {message}");
    1
}

fn fail_at(path: &str, message: &str) -> i32 {
    let _ = writeln!(io::stderr(), "{path}: error: {message}");
    1
}

/// The executable `tool` names: a path, or a name found on `PATH`.
pub(crate) fn on_path(tool: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        // Windows executables end in .exe, which the name may leave out.
        let program = |path: PathBuf| -> Option<PathBuf> {
            let mut with_exe = path.clone().into_os_string();
            with_exe.push(".exe");
            let with_exe = PathBuf::from(with_exe);
            if with_exe.is_file() {
                Some(with_exe)
            } else {
                (path.extension().is_some() && path.is_file()).then_some(path)
            }
        };
        if tool.contains(['/', '\\']) {
            return program(PathBuf::from(tool));
        }
        return std::env::split_paths(&std::env::var_os("PATH")?)
            .filter(|dir| !dir.as_os_str().is_empty())
            .find_map(|dir| program(dir.join(tool)));
    }
    if tool.contains('/') {
        let path = PathBuf::from(tool);
        return path.is_file().then_some(path);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(tool))
        .find(|path| path.is_file())
}

pub(crate) fn tool(variable: &str, default: &str) -> String {
    std::env::var(variable)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// The last `-O` level on the command line.
pub(crate) fn level_of(link_line: &[LinkArg]) -> Level {
    link_line
        .iter()
        .filter_map(|item| match item {
            LinkArg::Option(option) => Level::parse(option.first()?),
            LinkArg::File(_) => None,
        })
        .next_back()
        .unwrap_or_default()
}

/// `-c` or `-S`: writes the object file or assembly for one module's IR.
pub(crate) fn write_output(options: &Options, input: &str, ir: &str, output: &str) -> i32 {
    let target = options.pp.target;
    let arch = match arch_of(target) {
        Some(arch) if supported(target) => arch,
        _ => {
            return fail(&format!(
                "-c and -S through the LLVM library need a Linux target on an x86-64 or AArch64 Linux host, a macOS target on a macOS host, or a Windows x64 target on a Windows or Linux host, not {} for {}",
                target.name(),
                Target::host().name()
            ))
        }
    };
    let llvm = match library_for(arch) {
        Ok(llvm) => llvm,
        Err(message) => return fail(&message),
    };
    let file_type = if options.wants_assembly() {
        FileType::Assembly
    } else {
        FileType::Object
    };
    let level = level_of(&options.link_line);
    let bytes = match llvm.compile(ir.as_bytes(), input, &target.triple(), level, file_type) {
        Ok(bytes) => bytes,
        Err(message) => return fail_at(input, &message),
    };
    let written = if output == "-" {
        let mut stdout = io::stdout().lock();
        stdout.write_all(&bytes).and_then(|()| stdout.flush())
    } else {
        std::fs::write(output, &bytes)
    };
    match written {
        Ok(()) => 0,
        Err(err) => fail_at(
            if output == "-" { "<stdout>" } else { output },
            &crate::deps::plain_error(&err),
        ),
    }
}

/// What a non-C `--link` input is, by its extension.
#[derive(Debug, PartialEq, Eq)]
enum Input {
    Ir,
    Assembly,
    PreprocessedAssembly,
    Object,
}

fn input_kind(path: &str) -> Input {
    match Path::new(path).extension().and_then(|ext| ext.to_str()) {
        Some("ll" | "bc") => Input::Ir,
        Some("s") => Input::Assembly,
        Some("S" | "sx") => Input::PreprocessedAssembly,
        _ => Input::Object,
    }
}

/// A relative name starting with `@` or `-` would be read by the linker
/// as a response file or an option.
fn literal_path(path: &str) -> OsString {
    if path.starts_with('@') || path.starts_with('-') {
        format!("./{path}").into()
    } else {
        path.into()
    }
}

/// The user's part of the link line.
#[derive(Default, Debug)]
pub(crate) struct UserLink {
    /// `-L` directories, searched before the system's.
    pub(crate) dirs: Vec<OsString>,
    /// Objects, `-l` libraries and `-Wl,` options, in command-line order.
    pub(crate) items: Vec<OsString>,
    pub(crate) pthread: bool,
    pub(crate) static_link: bool,
    /// `-shared`: a shared library instead of an executable.
    pub(crate) shared: bool,
    /// `-rdynamic`: every symbol goes into the dynamic symbol table.
    pub(crate) export_dynamic: bool,
    /// True when the user supplied `-install_name` (directly or via `-Wl,`).
    pub(crate) has_install_name: bool,
}

impl UserLink {
    fn option(&mut self, option: &[String]) {
        let first = option[0].as_str();
        let value = || option.get(1).map(String::as_str).unwrap_or("");
        if first == "-L" {
            self.dirs.push(format!("-L{}", value()).into());
        } else if first.starts_with("-L") {
            self.dirs.push(first.into());
        } else if first == "-l" {
            self.items.push(format!("-l{}", value()).into());
        } else if first.starts_with("-l") {
            self.items.push(first.into());
        } else if let Some(rest) = first.strip_prefix("-Wl,") {
            for part in rest.split(',') {
                if part == "-install_name" {
                    self.has_install_name = true;
                }
                self.items.push(OsString::from(part));
            }
        } else if first == "-pthread" {
            self.pthread = true;
        } else if first == "-static" {
            self.static_link = true;
        } else if first == "-shared" || first == "-dynamiclib" {
            self.shared = true;
        } else if first == "-install_name" {
            self.has_install_name = true;
            self.items.push("-install_name".into());
            self.items.push(value().into());
        } else if matches!(first, "-compatibility_version" | "-current_version") {
            self.items.push(first.into());
            self.items.push(value().into());
        } else if first == "-rdynamic" {
            self.export_dynamic = true;
        }
        // -O levels were read by level_of.
    }
}

/// Compiles modules into objects in a scratch directory.
struct Builder<'a> {
    llvm: &'a Llvm,
    arch: Arch,
    cross: bool,
    /// A macOS target.
    darwin: bool,
    /// A Windows target.
    windows: bool,
    triple: String,
    level: Level,
    asm_args: Vec<String>,
    scratch: Scratch,
}

impl Builder<'_> {
    fn object(&self, index: usize, name: &str, ir: &[u8]) -> Result<PathBuf, i32> {
        let bytes = self
            .llvm
            .compile(ir, name, &self.triple, self.level, FileType::Object)
            .map_err(|message| fail_at(name, &message))?;
        let path = self.scratch.path_with(index, name, "o");
        std::fs::write(&path, bytes)
            .map_err(|err| fail_at(&path.to_string_lossy(), &crate::deps::plain_error(&err)))?;
        Ok(path)
    }

    fn assemble(&self, index: usize, name: &str, source: &Path) -> Result<PathBuf, i32> {
        if self.windows && tool("HCC_AS", "").is_empty() {
            // MSVC has no assembler for GNU syntax, so the LLVM library
            // assembles for both Windows toolchains.
            let text = std::fs::read(source)
                .map_err(|err| fail_at(name, &crate::deps::plain_error(&err)))?;
            let module = crate::link_coff::assembly_module(&text);
            return self.object(index, name, module.as_bytes());
        }
        let path = self.scratch.path_with(index, name, "o");
        let assembler = tool(
            "HCC_AS",
            &default_assembler(self.arch, self.cross, self.darwin),
        );
        let mut command = Command::new(&assembler);
        if self.darwin {
            // Apple's assembler driver is found through `xcrun` and runs
            // shell utilities such as `dirname`, so it needs the system
            // directories on its PATH even when the caller's PATH is small.
            let mut dirs = vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")];
            if let Some(path) = std::env::var_os("PATH") {
                dirs.extend(std::env::split_paths(&path));
            }
            if let Ok(path) = std::env::join_paths(dirs) {
                command.env("PATH", path);
            }
        }
        if self.darwin {
            // Apple's `as` takes `-arch`; it has no `--64`.
            command.args(["-arch", crate::link_macho::macho_arch(self.arch)]);
        } else if self.arch == Arch::X86_64 && !self.windows {
            command.arg("--64");
        }
        let status = command
            .args(&self.asm_args)
            .arg(source)
            .arg("-o")
            .arg(&path)
            .status();
        match status {
            Ok(status) if status.success() => Ok(path),
            Ok(status) => Err(fail_at(
                name,
                &format!("{assembler} failed to assemble ({status})"),
            )),
            Err(err) => Err(fail(&format!(
                "cannot run '{assembler}' to assemble {name}: {err}; install GNU binutils or set \
                 HCC_AS to an assembler's path"
            ))),
        }
    }
}

/// `--link` through the LLVM library. Returns the exit status.
pub(crate) fn link(options: &Options, llvm: &Llvm, toolchain: &Toolchain) -> i32 {
    match link_inner(options, llvm, toolchain) {
        Ok(()) => 0,
        Err(status) => status,
    }
}

fn link_inner(options: &Options, llvm: &Llvm, toolchain: &Toolchain) -> Result<(), i32> {
    let output = options.output.as_deref().expect("checked by parse_args");
    let target = options.pp.target;
    let scratch = Scratch::new().map_err(|err| {
        fail(&format!(
            "cannot create a temporary directory for the objects: {err}"
        ))
    })?;
    let (arch, cross, darwin) = match toolchain {
        Toolchain::Linux(linux) => (linux.arch, linux.cross, false),
        Toolchain::Darwin(darwin) => (darwin.arch(), is_cross(target), true),
        Toolchain::Coff(_) => (Arch::X86_64, is_cross(target), false),
    };
    let windows = matches!(toolchain, Toolchain::Coff(_));
    let builder = Builder {
        llvm,
        arch,
        cross,
        darwin,
        windows,
        triple: target.triple(),
        level: level_of(&options.link_line),
        asm_args: options.asm_args.clone(),
        scratch,
    };
    let mut user = UserLink::default();
    let mut uses_threads = false;
    let given = |flag: &str| {
        options
            .link_line
            .iter()
            .any(|item| matches!(item, LinkArg::Option(option) if option[0] == flag))
    };
    if (given("-shared") || given("-dynamiclib")) && given("-static") {
        return Err(fail(
            "-shared and -static cannot be combined through the LLVM library",
        ));
    }
    if darwin && given("-static") {
        return Err(fail(
            "-static is not supported on macOS, which has no static system libraries",
        ));
    }
    for (index, item) in options.link_line.iter().enumerate() {
        let input = match item {
            LinkArg::Option(option) => {
                user.option(option);
                continue;
            }
            LinkArg::File(input) => input,
        };
        if is_foreign_source(input) {
            return Err(fail_at(
                input,
                "hcc takes C sources (.c, .i), LLVM IR, objects and libraries; \
                 this file is not one of them",
            ));
        }
        if options.is_c_input(options.input_index_of_link_file(index), input) {
            let source = read_source(input)?;
            crate::driver::dep_begin(options);
            let compiled = compile_source(options, input, &source)?;
            let status =
                crate::driver::dep_end(options, options.input_index_of_link_file(index), input);
            if status != 0 {
                return Err(status);
            }
            uses_threads |= declares_c11_threads(&compiled.ir);
            user.items
                .push(builder.object(index, input, compiled.ir.as_bytes())?.into());
            continue;
        }
        let kind = match options.assembly_input(options.input_index_of_link_file(index), input) {
            Some(false) => Input::Assembly,
            Some(true) => Input::PreprocessedAssembly,
            None => input_kind(input),
        };
        match kind {
            Input::Ir => {
                let ir = std::fs::read(input)
                    .map_err(|err| fail_at(input, &crate::deps::plain_error(&err)))?;
                uses_threads |= std::str::from_utf8(&ir).is_ok_and(declares_c11_threads);
                user.items.push(builder.object(index, input, &ir)?.into());
            }
            Input::Assembly => {
                let source = if input == "-" {
                    let text = read_source(input)?;
                    let path = builder.scratch.path_with(index, "stdin", "s");
                    std::fs::write(&path, text).map_err(|err| {
                        fail_at(&path.to_string_lossy(), &crate::deps::plain_error(&err))
                    })?;
                    path
                } else {
                    PathBuf::from(literal_path(input))
                };
                user.items
                    .push(builder.assemble(index, input, &source)?.into());
            }
            Input::PreprocessedAssembly => {
                let source = read_source(input)?;
                crate::driver::dep_begin(options);
                let mut pp = options.pp.clone();
                pp.gnu = true;
                pp.definitions.insert(
                    0,
                    CliMacro::Define {
                        name: "__ASSEMBLER__".to_string(),
                        replacement: Some("1".to_string()),
                    },
                );
                let text = preprocess_assembly(&source, input, &pp).map_err(|diag| {
                    let _ = writeln!(io::stderr(), "{diag}");
                    1
                })?;
                let path = builder.scratch.path_with(index, input, "s");
                std::fs::write(&path, text).map_err(|err| {
                    fail_at(&path.to_string_lossy(), &crate::deps::plain_error(&err))
                })?;
                user.items
                    .push(builder.assemble(index, input, &path)?.into());
                let status =
                    crate::driver::dep_end(options, options.input_index_of_link_file(index), input);
                if status != 0 {
                    return Err(status);
                }
            }
            Input::Object => user.items.push(literal_path(input)),
        }
    }
    if uses_threads {
        // The caller may already link the runtime, as the test harness does
        // on macOS by naming lib/threads.c on the command line.
        let runtime_given = threads_runtime().is_some_and(|runtime| {
            let runtime = std::fs::canonicalize(runtime).ok();
            options.link_line.iter().any(|item| {
                matches!(item, LinkArg::File(input)
                    if runtime.is_some() && std::fs::canonicalize(input).ok() == runtime)
            })
        });
        if !runtime_given && needs_threads_runtime(target, &options.pp.system_dirs) {
            let runtime = threads_runtime().ok_or_else(|| {
                fail(&format!(
                    "the program uses <threads.h>, which needs lib/threads.c on {}, \
                     but it was not found next to hcc (expected ../lib/threads.c)",
                    target.name()
                ))
            })?;
            let ir = runtime_ir(options, &runtime)?;
            let name = runtime.to_string_lossy();
            user.items
                .push(builder.object(usize::MAX, &name, ir.as_bytes())?.into());
        }
        // Windows' threads are in kernel32, which is always linked.
        user.pthread |= !windows;
    }
    let (args, linker) = match toolchain {
        Toolchain::Linux(linux) => (linux.link_args(&user, output), linux.linker.as_str()),
        Toolchain::Darwin(darwin) => (darwin.link_args(&user, output), darwin.linker()),
        Toolchain::Coff(coff) => {
            coff.check(&user).map_err(|message| fail(&message))?;
            (coff.link_args(&user, output), coff.linker())
        }
    };
    let mut command = match toolchain {
        Toolchain::Coff(coff) => {
            use std::io::Write;
            let mut command = coff.command();
            // link.exe reports its errors on standard output. Pass them on
            // as diagnostics on standard error, as other linkers do.
            let _ = std::io::stdout().flush();
            command.stdout(std::io::stderr());
            command
        }
        _ => Command::new(linker),
    };
    match command.args(&args).status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(fail(&format!(
            "{linker} failed to link '{output}' ({status})"
        ))),
        Err(err) => Err(fail(&format!("cannot run '{linker}' to link: {err}"))),
    }
}

/// The compiler runtime linked after the program.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Runtime {
    /// GCC's runtime directory (`crtbegin*.o`, `crtend*.o`, `libgcc`).
    Libgcc(PathBuf),
    /// compiler-rt's start-up objects and builtins archive.
    CompilerRt {
        begin: PathBuf,
        end: PathBuf,
        builtins: PathBuf,
    },
}

/// The linker, start-up files and libraries of this Linux system.
#[derive(Debug, Clone)]
pub(crate) struct Linux {
    arch: Arch,
    /// Whether `arch` is not the host's.
    cross: bool,
    linker: String,
    /// The directory with `Scrt1.o`, `crti.o` and `crtn.o`.
    crt: PathBuf,
    lib_dirs: Vec<PathBuf>,
    runtime: Runtime,
}

/// Where the C library's files for `arch` are installed, in search order.
fn library_dirs(arch: Arch, cross: bool) -> Vec<String> {
    let triple = format!("{}-linux-gnu", arch_name(arch));
    if cross {
        // The host's /usr/lib holds the host's libraries, so a cross link
        // searches only the target's own directories: multiarch ones and
        // the Debian/Ubuntu cross libraries (/usr/aarch64-linux-gnu/lib).
        return vec![
            format!("/lib/{triple}"),
            format!("/usr/lib/{triple}"),
            format!("/usr/{triple}/lib"),
        ];
    }
    vec![
        format!("/lib/{triple}"),
        "/lib64".to_string(),
        format!("/usr/lib/{triple}"),
        "/usr/lib64".to_string(),
        "/lib".to_string(),
        "/usr/lib".to_string(),
    ]
}

/// Where GCC's runtime directories for `arch` are installed.
fn gcc_roots(cross: bool) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if cross {
        roots.push(PathBuf::from("/usr/lib/gcc-cross"));
    }
    roots.extend(["/usr/lib/gcc", "/usr/lib64/gcc", "/usr/local/lib/gcc"].map(PathBuf::from));
    roots
}

/// GNU ld's emulation for `arch`.
fn emulation(arch: Arch) -> &'static str {
    match arch {
        Arch::X86_64 => "elf_x86_64",
        Arch::Aarch64 => "aarch64linux",
    }
}

/// The program interpreter of a dynamically linked executable.
fn dynamic_linker(arch: Arch) -> &'static str {
    match arch {
        Arch::X86_64 => "/lib64/ld-linux-x86-64.so.2",
        Arch::Aarch64 => "/lib/ld-linux-aarch64.so.1",
    }
}

/// The system tools and libraries for the target.
#[derive(Debug, Clone)]
pub(crate) enum Toolchain {
    Linux(Linux),
    Darwin(crate::link_macho::Darwin),
    Coff(crate::link_coff::Coff),
}

impl Linux {
    fn find(llvm: &Llvm, arch: Arch, cross: bool) -> Result<Linux, String> {
        let linker = tool("HCC_LD", &binutil(arch, cross, "ld"));
        if on_path(&linker).is_none() {
            let package = if cross {
                format!("the {}-linux-gnu cross binutils or LLD", arch_name(arch))
            } else {
                "GNU binutils or LLD".to_string()
            };
            return Err(format!(
                "cannot find the linker '{linker}'; install {package}, or set HCC_LD \
                 to a linker's path"
            ));
        }
        let lib_dirs: Vec<PathBuf> = library_dirs(arch, cross)
            .into_iter()
            .map(PathBuf::from)
            .filter(|dir| dir.is_dir())
            .collect();
        let crt = lib_dirs
            .iter()
            .find(|dir| {
                ["Scrt1.o", "crt1.o", "crti.o", "crtn.o"]
                    .iter()
                    .all(|file| dir.join(file).is_file())
            })
            .cloned()
            .ok_or_else(|| {
                "cannot find the C library's start-up files (Scrt1.o, crti.o, crtn.o); \
                 install the C library's development files (libc6-dev or glibc-devel)"
                    .to_string()
            })?;
        let runtime = find_libgcc(&gcc_roots(cross), arch)
            .or_else(|| find_compiler_rt(llvm, arch))
            .ok_or_else(|| {
                "cannot find a compiler runtime (libgcc with crtbeginS.o, or compiler-rt); \
                 install libgcc-dev or libclang-rt"
                    .to_string()
            })?;
        Ok(Linux {
            arch,
            cross,
            linker,
            crt,
            lib_dirs,
            runtime,
        })
    }

    /// The linker's command line for a Linux executable or shared library.
    fn link_args(&self, user: &UserLink, output: &str) -> Vec<OsString> {
        let mut args: Vec<OsString> = Vec::new();
        let mut push = |arg: &str| args.push(arg.into());
        push("--hash-style=gnu");
        push("--build-id");
        push("--eh-frame-hdr");
        push("-m");
        push(emulation(self.arch));
        if user.export_dynamic {
            push("--export-dynamic");
        }
        if user.shared {
            push("-shared");
        } else if user.static_link {
            push("-static");
        } else {
            push("-pie");
            push("-dynamic-linker");
            push(dynamic_linker(self.arch));
        }
        push("-o");
        push(output);

        let start = if user.static_link {
            "crt1.o"
        } else {
            "Scrt1.o"
        };
        // A shared library has no program entry point.
        if !user.shared {
            args.push(self.crt.join(start).into());
        }
        args.push(self.crt.join("crti.o").into());
        let (begin, end) = match &self.runtime {
            Runtime::Libgcc(dir) if user.static_link => {
                let begin = if dir.join("crtbeginT.o").is_file() {
                    "crtbeginT.o"
                } else {
                    "crtbegin.o"
                };
                (dir.join(begin), dir.join("crtend.o"))
            }
            Runtime::Libgcc(dir) => (dir.join("crtbeginS.o"), dir.join("crtendS.o")),
            Runtime::CompilerRt { begin, end, .. } => (begin.clone(), end.clone()),
        };
        args.push(begin.into());

        args.extend(user.dirs.iter().cloned());
        let runtime_dir = match &self.runtime {
            Runtime::Libgcc(dir) => Some(dir.as_path()),
            Runtime::CompilerRt { .. } => None,
        };
        for dir in runtime_dir
            .into_iter()
            .chain(self.lib_dirs.iter().map(PathBuf::as_path))
        {
            let mut arg = OsString::from("-L");
            arg.push(dir);
            args.push(arg);
        }
        args.extend(user.items.iter().cloned());

        let mut tail: Vec<OsString> = Vec::new();
        match &self.runtime {
            Runtime::Libgcc(_) if user.static_link => {
                tail.extend(["--start-group", "-lgcc", "-lgcc_eh"].map(OsString::from));
                if user.pthread {
                    tail.push("-lpthread".into());
                }
                tail.extend(["-lc", "--end-group"].map(OsString::from));
            }
            Runtime::Libgcc(_) => {
                let gcc = ["-lgcc", "--as-needed", "-lgcc_s", "--no-as-needed"];
                tail.extend(gcc.map(OsString::from));
                if user.pthread {
                    tail.push("-lpthread".into());
                }
                tail.push("-lc".into());
                tail.extend(gcc.map(OsString::from));
            }
            Runtime::CompilerRt { builtins, .. } => {
                // compiler-rt has no unwinder, which the C library needs.
                let unwind = self.unwinder(user.static_link);
                if user.static_link {
                    tail.push("--start-group".into());
                }
                tail.push(builtins.into());
                if user.pthread {
                    tail.push("-lpthread".into());
                }
                tail.push("-lc".into());
                if user.static_link {
                    if let Some(unwind) = unwind {
                        tail.push(unwind.into());
                    }
                    tail.push("--end-group".into());
                } else {
                    tail.push(builtins.into());
                    if let Some(unwind) = unwind {
                        tail.extend(["--as-needed", unwind, "--no-as-needed"].map(OsString::from));
                    }
                }
            }
        }
        args.extend(tail);
        args.push(end.into());
        args.push(self.crt.join("crtn.o").into());
        args
    }

    /// The unwinder to link beside compiler-rt, if one is installed.
    fn unwinder(&self, static_link: bool) -> Option<&'static str> {
        let has = |file: &str| self.lib_dirs.iter().any(|dir| dir.join(file).exists());
        if static_link {
            return has("libunwind.a").then_some("-lunwind");
        }
        if has("libgcc_s.so.1") {
            Some("-l:libgcc_s.so.1")
        } else if has("libunwind.so") {
            Some("-lunwind")
        } else {
            None
        }
    }
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    dirs
}

/// The numeric parts of a version directory name (`14.2.0`).
fn version_key(dir: &Path) -> Vec<u32> {
    dir.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .split(['.', '-'])
        .map_while(|part| part.parse().ok())
        .collect()
}

/// Whether a runtime directory name is a Linux triple for `arch`.
fn is_linux_triple(name: &str, arch: Arch) -> bool {
    name.strip_prefix(arch_name(arch))
        .is_some_and(|rest| rest.starts_with('-'))
        && name.contains("linux")
        && !name.contains("x32")
        && !name.contains("ilp32")
}

/// The newest GCC runtime for `arch` Linux under `roots`
/// (`ROOT/ARCH-*-linux*/VERSION`).
fn find_libgcc(roots: &[PathBuf], arch: Arch) -> Option<Runtime> {
    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    for root in roots {
        for triple in subdirs(root) {
            let name = triple.file_name()?.to_str()?;
            if !is_linux_triple(name, arch) {
                continue;
            }
            for dir in subdirs(&triple) {
                let complete = [
                    "crtbeginS.o",
                    "crtendS.o",
                    "crtbegin.o",
                    "crtend.o",
                    "libgcc.a",
                ]
                .iter()
                .all(|file| dir.join(file).is_file());
                let key = version_key(&dir);
                if complete && best.as_ref().is_none_or(|(seen, _)| key > *seen) {
                    best = Some((key, dir));
                }
            }
        }
    }
    best.map(|(_, dir)| Runtime::Libgcc(dir))
}

/// compiler-rt installed beside the LLVM library in use.
fn find_compiler_rt(llvm: &Llvm, arch: Arch) -> Option<Runtime> {
    let major = llvm.version.0;
    let mut clang_dirs = Vec::new();
    if let Some(lib) = llvm.path.parent() {
        clang_dirs.push(lib.join("clang"));
        clang_dirs.push(lib.join(format!("llvm-{major}/lib/clang")));
        if let Some(prefix) = lib.parent() {
            clang_dirs.push(prefix.join(format!("llvm-{major}/lib/clang")));
            clang_dirs.push(prefix.join(format!("lib64/llvm{major}/lib/clang")));
        }
    }
    clang_dirs.push(format!("/usr/lib/llvm-{major}/lib/clang").into());
    clang_dirs.push(format!("/usr/lib64/llvm{major}/lib/clang").into());
    for clang in clang_dirs {
        let mut versions = subdirs(&clang);
        versions.sort_by_key(|dir| std::cmp::Reverse(version_key(dir)));
        for version in versions {
            if let Some(runtime) = compiler_rt_in(&version.join("lib"), arch) {
                return Some(runtime);
            }
        }
    }
    None
}

/// compiler-rt's files in `lib`, in either of its two layouts.
fn compiler_rt_in(lib: &Path, arch: Arch) -> Option<Runtime> {
    let mut layouts = vec![(lib.join("linux"), format!("-{}", arch_name(arch)))];
    for dir in subdirs(lib) {
        let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if is_linux_triple(name, arch) {
            layouts.push((dir, String::new()));
        }
    }
    layouts.into_iter().find_map(|(dir, suffix)| {
        let begin = dir.join(format!("clang_rt.crtbegin{suffix}.o"));
        let end = dir.join(format!("clang_rt.crtend{suffix}.o"));
        let builtins = dir.join(format!("libclang_rt.builtins{suffix}.a"));
        (begin.is_file() && end.is_file() && builtins.is_file()).then_some(Runtime::CompilerRt {
            begin,
            end,
            builtins,
        })
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn toolchain(runtime: Runtime) -> Linux {
        Linux {
            arch: Arch::X86_64,
            cross: false,
            linker: "ld".into(),
            crt: "/crt".into(),
            lib_dirs: vec!["/usr/lib".into()],
            runtime,
        }
    }

    fn strings(args: Vec<OsString>) -> Vec<String> {
        args.into_iter()
            .map(|arg| arg.into_string().unwrap())
            .collect()
    }

    fn option(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn dynamic_link_line() {
        let mut user = UserLink::default();
        user.items.push("a.o".into());
        for parts in [
            &["-O2"][..],
            &["-L", "/opt/lib"],
            &["-l", "m"],
            &["-Wl,-z,now"],
            &["-pthread"],
        ] {
            user.option(&option(parts));
        }
        let args = strings(toolchain(Runtime::Libgcc("/gcc".into())).link_args(&user, "prog"));
        assert_eq!(
            args,
            [
                "--hash-style=gnu",
                "--build-id",
                "--eh-frame-hdr",
                "-m",
                "elf_x86_64",
                "-pie",
                "-dynamic-linker",
                "/lib64/ld-linux-x86-64.so.2",
                "-o",
                "prog",
                "/crt/Scrt1.o",
                "/crt/crti.o",
                "/gcc/crtbeginS.o",
                "-L/opt/lib",
                "-L/gcc",
                "-L/usr/lib",
                "a.o",
                "-lm",
                "-z",
                "now",
                "-lgcc",
                "--as-needed",
                "-lgcc_s",
                "--no-as-needed",
                "-lpthread",
                "-lc",
                "-lgcc",
                "--as-needed",
                "-lgcc_s",
                "--no-as-needed",
                "/gcc/crtendS.o",
                "/crt/crtn.o",
            ]
        );
    }

    #[test]
    fn static_link_line() {
        let mut user = UserLink::default();
        user.option(&option(&["-static"]));
        user.items.push("a.o".into());
        let args = strings(toolchain(Runtime::Libgcc("/gcc".into())).link_args(&user, "prog"));
        assert!(args.contains(&"-static".to_string()));
        assert!(!args.contains(&"-pie".to_string()));
        assert!(args.contains(&"/crt/crt1.o".to_string()));
        let tail = &args[args.len() - 7..];
        assert_eq!(
            tail,
            [
                "--start-group",
                "-lgcc",
                "-lgcc_eh",
                "-lc",
                "--end-group",
                "/gcc/crtend.o",
                "/crt/crtn.o"
            ]
        );
    }

    #[test]
    fn shared_and_export_dynamic_link_line() {
        let mut user = UserLink::default();
        user.option(&option(&["-shared"]));
        user.option(&option(&["-rdynamic"]));
        user.items.push("a.o".into());
        let args = strings(toolchain(Runtime::Libgcc("/gcc".into())).link_args(&user, "liba.so"));
        assert_eq!(
            &args[5..12],
            [
                "--export-dynamic",
                "-shared",
                "-o",
                "liba.so",
                "/crt/crti.o",
                "/gcc/crtbeginS.o",
                "-L/gcc",
            ]
        );
        assert!(!args.contains(&"-pie".to_string()));
        assert!(!args.contains(&"-dynamic-linker".to_string()));
        assert_eq!(&args[args.len() - 2..], ["/gcc/crtendS.o", "/crt/crtn.o"]);

        let mut user = UserLink::default();
        user.option(&option(&["-rdynamic"]));
        let args = strings(toolchain(Runtime::Libgcc("/gcc".into())).link_args(&user, "prog"));
        assert_eq!(&args[5..7], ["--export-dynamic", "-pie"]);
    }

    #[test]
    fn compiler_rt_link_line() {
        let runtime = Runtime::CompilerRt {
            begin: "/rt/b.o".into(),
            end: "/rt/e.o".into(),
            builtins: "/rt/lib.a".into(),
        };
        let user = UserLink {
            items: vec!["a.o".into()],
            ..UserLink::default()
        };
        let dir = std::env::temp_dir().join(format!("hcc-unwind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut chain = toolchain(runtime);
        chain.lib_dirs = vec![dir.clone()];
        let search = format!("-L{}", dir.display());
        let args = strings(chain.link_args(&user, "prog"));
        std::fs::write(dir.join("libgcc_s.so.1"), b"").unwrap();
        let with_unwind = strings(chain.link_args(&user, "prog"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            &args[args.len() - 7..],
            [
                search.as_str(),
                "a.o",
                "/rt/lib.a",
                "-lc",
                "/rt/lib.a",
                "/rt/e.o",
                "/crt/crtn.o"
            ]
        );
        assert_eq!(
            &with_unwind[with_unwind.len() - 6..],
            [
                "/rt/lib.a",
                "--as-needed",
                "-l:libgcc_s.so.1",
                "--no-as-needed",
                "/rt/e.o",
                "/crt/crtn.o"
            ]
        );
    }

    #[test]
    fn inputs_and_levels() {
        assert_eq!(input_kind("a.ll"), Input::Ir);
        assert_eq!(input_kind("a.bc"), Input::Ir);
        assert_eq!(input_kind("a.s"), Input::Assembly);
        assert_eq!(input_kind("a.S"), Input::PreprocessedAssembly);
        assert_eq!(input_kind("libz.a"), Input::Object);
        assert_eq!(literal_path("@x.o"), OsString::from("./@x.o"));
        let line = [
            LinkArg::Option(option(&["-O2"])),
            LinkArg::File("a.c".into()),
            LinkArg::Option(option(&["-Os"])),
        ];
        assert_eq!(level_of(&line), Level::Os);
        assert_eq!(level_of(&[]), Level::O0);
    }

    #[test]
    fn assembly_preprocessing_keeps_comments_and_quotes() {
        let pp = crate::pp::PpOptions {
            gnu: true,
            ..Default::default()
        };
        let source = "# helper routine\n# 12 \"x\"\n#define N 4\n.text # don't\n  movl $N, %eax\n";
        let text = preprocess_assembly(source, "a.S", &pp).unwrap();
        assert!(text.contains("# helper routine"), "{text}");
        assert!(text.contains("# 12 \"x\""), "{text}");
        assert!(text.contains("don't"), "{text}");
        assert!(text.contains("$4"), "{text}");
        // C preprocessing is unchanged afterwards.
        assert!(crate::pp::preprocess(source, "a.c", &pp).is_err());
        // On MSVC `$` is part of C identifiers but not of assembly ones.
        let before = crate::target::current();
        let msvc = crate::pp::PpOptions {
            gnu: true,
            target: crate::target::Target::parse("x86_64-pc-windows-msvc").unwrap(),
            ..Default::default()
        };
        let text = preprocess_assembly(source, "a.S", &msvc);
        let c_text = crate::pp::preprocess("#define a$b 5\na$b\n", "a.c", &msvc);
        crate::target::set(before);
        assert!(text.unwrap().contains("$4"));
        assert_eq!(c_text.unwrap().trim(), "5");
    }

    #[test]
    fn newest_libgcc_wins() {
        let root = std::env::temp_dir().join(format!("hcc-libgcc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for version in ["9", "14", "13.2"] {
            let dir = root.join("x86_64-linux-gnu").join(version);
            std::fs::create_dir_all(&dir).unwrap();
            for file in [
                "crtbeginS.o",
                "crtendS.o",
                "crtbegin.o",
                "crtend.o",
                "libgcc.a",
            ] {
                std::fs::write(dir.join(file), b"").unwrap();
            }
        }
        let found = find_libgcc(std::slice::from_ref(&root), Arch::X86_64);
        let other = find_libgcc(std::slice::from_ref(&root), Arch::Aarch64);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            found,
            Some(Runtime::Libgcc(root.join("x86_64-linux-gnu/14")))
        );
        assert_eq!(other, None);
    }

    #[test]
    fn aarch64_link_line() {
        let user = UserLink {
            items: vec!["a.o".into()],
            ..UserLink::default()
        };
        let x86 = toolchain(Runtime::Libgcc("/gcc".into()));
        let arm = Linux {
            arch: Arch::Aarch64,
            ..x86.clone()
        };
        let mut expected = strings(x86.link_args(&user, "prog"));
        expected[4] = "aarch64linux".into();
        expected[7] = "/lib/ld-linux-aarch64.so.1".into();
        assert_eq!(strings(arm.link_args(&user, "prog")), expected);
    }

    #[test]
    fn native_and_cross_tools() {
        assert_eq!(arch_of(Target::X86_64Linux), Some(Arch::X86_64));
        assert_eq!(arch_of(Target::Aarch64Linux), Some(Arch::Aarch64));
        assert_eq!(
            arch_of(Target::parse("arm64-apple-macos").unwrap()),
            Some(Arch::Aarch64)
        );
        assert_eq!(
            supported(Target::parse("arm64-apple-macos").unwrap()),
            cfg!(target_os = "macos")
        );
        assert_eq!(binutil(Arch::Aarch64, false, "ld"), "ld");
        assert_eq!(binutil(Arch::Aarch64, true, "ld"), "aarch64-linux-gnu-ld");
        assert_eq!(binutil(Arch::X86_64, true, "as"), "x86_64-linux-gnu-as");
        assert_eq!(
            default_assembler(Arch::X86_64, true, false),
            "x86_64-linux-gnu-as"
        );
        assert_eq!(default_assembler(Arch::X86_64, true, true), "as");
        assert_eq!(default_assembler(Arch::Aarch64, true, true), "as");
        assert_eq!(
            library_dirs(Arch::Aarch64, false),
            [
                "/lib/aarch64-linux-gnu",
                "/lib64",
                "/usr/lib/aarch64-linux-gnu",
                "/usr/lib64",
                "/lib",
                "/usr/lib"
            ]
        );
        let cross = library_dirs(Arch::Aarch64, true);
        assert!(cross.contains(&"/usr/aarch64-linux-gnu/lib".to_string()));
        assert!(cross.iter().all(|dir| dir.contains("aarch64-linux-gnu")));
        assert_eq!(gcc_roots(true)[0], PathBuf::from("/usr/lib/gcc-cross"));
        assert_eq!(gcc_roots(false)[0], PathBuf::from("/usr/lib/gcc"));
    }

    #[test]
    fn runtime_triples() {
        assert!(is_linux_triple("aarch64-linux-gnu", Arch::Aarch64));
        assert!(is_linux_triple("aarch64-redhat-linux", Arch::Aarch64));
        assert!(!is_linux_triple("aarch64_be-linux-gnu", Arch::Aarch64));
        assert!(!is_linux_triple("aarch64-linux-gnu_ilp32", Arch::Aarch64));
        assert!(!is_linux_triple("x86_64-linux-gnux32", Arch::X86_64));
        assert!(!is_linux_triple("x86_64-w64-mingw32", Arch::X86_64));
    }

    #[test]
    fn compiler_rt_layouts() {
        let lib = std::env::temp_dir().join(format!("hcc-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&lib);
        let linux = lib.join("linux");
        std::fs::create_dir_all(&linux).unwrap();
        for file in [
            "clang_rt.crtbegin-aarch64.o",
            "clang_rt.crtend-aarch64.o",
            "libclang_rt.builtins-aarch64.a",
        ] {
            std::fs::write(linux.join(file), b"").unwrap();
        }
        let per_target = lib.join("x86_64-unknown-linux-gnu");
        std::fs::create_dir_all(&per_target).unwrap();
        for file in [
            "clang_rt.crtbegin.o",
            "clang_rt.crtend.o",
            "libclang_rt.builtins.a",
        ] {
            std::fs::write(per_target.join(file), b"").unwrap();
        }
        let arm = compiler_rt_in(&lib, Arch::Aarch64);
        let x86 = compiler_rt_in(&lib, Arch::X86_64);
        let _ = std::fs::remove_dir_all(&lib);
        assert_eq!(
            arm,
            Some(Runtime::CompilerRt {
                begin: linux.join("clang_rt.crtbegin-aarch64.o"),
                end: linux.join("clang_rt.crtend-aarch64.o"),
                builtins: linux.join("libclang_rt.builtins-aarch64.a"),
            })
        );
        assert_eq!(
            x86,
            Some(Runtime::CompilerRt {
                begin: per_target.join("clang_rt.crtbegin.o"),
                end: per_target.join("clang_rt.crtend.o"),
                builtins: per_target.join("libclang_rt.builtins.a"),
            })
        );
    }
}

/// Run a linker query with no input files (such as `hcc -Wl,--version`).
pub(crate) fn run_linker_query(options: &Options) -> i32 {
    let target = options.pp.target;
    let mut ld_args: Vec<String> = Vec::new();
    for item in &options.link_line {
        if let LinkArg::Option(opt) = item {
            for a in opt {
                if let Some(rest) = a.strip_prefix("-Wl,") {
                    ld_args.extend(rest.split(',').map(String::from));
                }
            }
        }
    }
    match choose(options) {
        Ok(Some((_llvm, toolchain))) => {
            let (mut cmd, name) = match &toolchain {
                Toolchain::Linux(linux) => (Command::new(&linux.linker), linux.linker.as_str()),
                Toolchain::Darwin(darwin) => (Command::new(darwin.linker()), darwin.linker()),
                Toolchain::Coff(coff) => (coff.command(), coff.linker()),
            };
            match cmd.args(&ld_args).status() {
                Ok(status) => status.code().unwrap_or(1),
                Err(err) => fail(&format!("cannot run '{name}': {err}")),
            }
        }
        Ok(None) => {
            let clang = std::env::var("HCC_CLANG").unwrap_or_else(|_| "clang".to_string());
            let mut cmd = Command::new(&clang);
            cmd.arg(format!("--target={}", target.triple()));
            for item in &options.link_line {
                if let LinkArg::Option(opt) = item {
                    cmd.args(opt);
                }
            }
            match cmd.status() {
                Ok(status) => status.code().unwrap_or(1),
                Err(err) => fail(&format!("cannot run '{clang}': {err}")),
            }
        }
        Err(status) => status,
    }
}

/// `-c` on an assembly file (`.s`, `.S`, `.sx`, or `-x assembler*`)
/// through the LLVM library route (all supported platforms: Linux x86-64/ARM64,
/// macOS, Windows MinGW-w64/MSVC).
pub(crate) fn assemble_unit(options: &Options, input: &str, preprocess: bool, output: &str) -> i32 {
    let target = options.pp.target;
    let use_clang = matches!(options.llvm_driver, LlvmDriver::Clang)
        || (matches!(options.llvm_driver, LlvmDriver::Auto)
            && (!supported(target) || std::env::var_os("HCC_CLANG").is_some()));
    let arch = if use_clang {
        arch_of(target).unwrap_or(Arch::X86_64)
    } else {
        match arch_of(target) {
            Some(arch) if supported(target) => arch,
            _ => {
                return fail(&format!(
                    "-c on assembly supports Linux targets on Linux, macOS targets on macOS, \
                     and Windows x64 targets on Windows or Linux, not {} on {}",
                    target.name(),
                    Target::host().name()
                ));
            }
        }
    };
    let cross = is_cross(target);
    let darwin = target.is_apple();
    let windows = target.is_windows();
    let _scratch;
    let source_path: PathBuf = if preprocess || input == "-" {
        let source = match read_source(input) {
            Ok(text) => text,
            Err(status) => return status,
        };
        let text = if preprocess {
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
            match preprocess_assembly(&source, display, &pp) {
                Ok(text) => text,
                Err(diag) => {
                    let _ = writeln!(io::stderr(), "{diag}");
                    return 1;
                }
            }
        } else {
            source
        };
        let s = match Scratch::new() {
            Ok(s) => s,
            Err(err) => {
                return fail(&format!(
                    "cannot create a temporary directory for assembly: {err}"
                ));
            }
        };
        let path = s.path_with(0, if input == "-" { "stdin" } else { input }, "s");
        if let Err(err) = std::fs::write(&path, text) {
            return fail_at(&path.to_string_lossy(), &crate::deps::plain_error(&err));
        }
        _scratch = s;
        path
    } else {
        PathBuf::from(literal_path(input))
    };

    if use_clang {
        let clang = std::env::var("HCC_CLANG").unwrap_or_else(|_| "clang".to_string());
        let mut cmd = Command::new(&clang);
        cmd.arg(format!("--target={}", target.triple()));
        for a in &options.asm_args {
            cmd.arg(format!("-Wa,{a}"));
        }
        // The file may have any name, and preprocessing is already done.
        return match cmd
            .args(["-x", "assembler"])
            .arg("-c")
            .arg(&source_path)
            .arg("-o")
            .arg(output)
            .status()
        {
            Ok(status) if status.success() => 0,
            Ok(status) => fail_at(input, &format!("{clang} failed to assemble ({status})")),
            Err(err) => fail(&format!("cannot run '{clang}' to assemble {input}: {err}")),
        };
    }
    if windows && tool("HCC_AS", "").is_empty() {
        let llvm = match library_for(arch) {
            Ok(llvm) => llvm,
            Err(message) => return fail(&message),
        };
        let text = match std::fs::read(&source_path) {
            Ok(text) => text,
            Err(err) => return fail_at(input, &crate::deps::plain_error(&err)),
        };
        let module = crate::link_coff::assembly_module(&text);
        let level = level_of(&options.link_line);
        let bytes = match llvm.compile(
            module.as_bytes(),
            input,
            &target.triple(),
            level,
            FileType::Object,
        ) {
            Ok(bytes) => bytes,
            Err(message) => return fail_at(input, &message),
        };
        return match std::fs::write(output, &bytes) {
            Ok(()) => 0,
            Err(err) => fail_at(output, &crate::deps::plain_error(&err)),
        };
    }

    let assembler = tool("HCC_AS", &default_assembler(arch, cross, darwin));
    let mut command = Command::new(&assembler);
    if darwin {
        let mut dirs = vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")];
        if let Some(path) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&path));
        }
        if let Ok(path) = std::env::join_paths(dirs) {
            command.env("PATH", path);
        }
        command.args(["-arch", crate::link_macho::macho_arch(arch)]);
    } else if arch == Arch::X86_64 && !windows {
        command.arg("--64");
    }
    match command
        .args(&options.asm_args)
        .arg(&source_path)
        .arg("-o")
        .arg(output)
        .status()
    {
        Ok(status) if status.success() => 0,
        Ok(status) => fail_at(input, &format!("{assembler} failed to assemble ({status})")),
        Err(err) => fail(&format!(
            "cannot run '{assembler}' to assemble {input}: {err}; install GNU binutils or set \
             HCC_AS to an assembler's path"
        )),
    }
}
