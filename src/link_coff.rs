//! COFF linking for the LLVM library path on Windows x64 (PLAN.md step 21,
//! docs/LLVM_LIBRARY.md).
//!
//! hcc compiles each module to a COFF object through the LLVM library and
//! runs a linker itself:
//!
//! - MinGW-w64 (`x86_64-w64-windows-gnu`): a GNU-style PE linker (`ld` or
//!   `ld.lld`, with `-m i386pep`), MinGW-w64's start-up objects and
//!   libraries, and GCC's libgcc or compiler-rt.
//! - MSVC (`x86_64-pc-windows-msvc`): Microsoft's `link.exe` or `lld-link`,
//!   with the C runtime and Windows SDK libraries that `LIB` names.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::link_llvm::{on_path, UserLink};
use crate::target::Target;

/// MinGW-w64's name for the x86-64 Windows toolchain.
const MINGW_TRIPLE: &str = "x86_64-w64-mingw32";

fn windows_host() -> bool {
    Target::host().is_windows()
}

fn env_value(variable: &str) -> Option<String> {
    std::env::var(variable)
        .ok()
        .filter(|value| !value.is_empty())
}

fn env_path(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The subdirectories of `dir`, highest version first. Equal versions keep
/// reverse name order, so Debian's `14-win32` comes before `14-posix`.
fn versions_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort_by_key(|dir| {
        let name = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let key: Vec<u32> = name
            .split(['.', '-'])
            .map_while(|part| part.parse().ok())
            .collect();
        std::cmp::Reverse((key, name))
    });
    dirs
}

/// `path` without the `\\?\` prefix that `canonicalize` adds on Windows,
/// which some linkers do not accept.
fn plain_path(path: &Path) -> PathBuf {
    let spelled = text(path);
    match spelled.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// The installation prefix above a file in `PREFIX/bin` or `PREFIX/lib`.
fn prefix_of(file: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(file).ok()?;
    Some(plain_path(real.parent()?.parent()?))
}

fn tool_in(prefix: &Path, name: &str) -> Option<String> {
    let file = prefix
        .join("bin")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    file.is_file().then(|| text(&file))
}

fn found(name: &str) -> Option<String> {
    on_path(name).map(|path| text(&path))
}

/// Where the official LLVM installer for Windows puts LLVM.
pub(crate) fn llvm_install_dir() -> PathBuf {
    env_path("ProgramFiles")
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
        .join("LLVM")
}

/// LLVM installations that may hold a linker or compiler-rt: the one
/// libLLVM comes from, then the official Windows installation.
fn llvm_prefixes(llvm_path: &Path) -> Vec<PathBuf> {
    let mut prefixes: Vec<PathBuf> = prefix_of(llvm_path).into_iter().collect();
    if windows_host() {
        prefixes.push(llvm_install_dir());
    }
    prefixes
}

const COMPILER_RT_MINGW: [&str; 2] = [
    "windows/libclang_rt.builtins-x86_64.a",
    "x86_64-w64-windows-gnu/libclang_rt.builtins.a",
];
const COMPILER_RT_MSVC: [&str; 2] = [
    "windows/clang_rt.builtins-x86_64.lib",
    "x86_64-pc-windows-msvc/clang_rt.builtins.lib",
];

/// compiler-rt's builtins archive under `PREFIX/lib/clang`.
fn compiler_rt_in(prefix: &Path, names: &[&str]) -> Option<PathBuf> {
    versions_in(&prefix.join("lib").join("clang"))
        .into_iter()
        .find_map(|version| {
            names
                .iter()
                .map(|name| version.join("lib").join(name))
                .find(|file| file.is_file())
        })
}

// ---------------------------------------------------------------- MinGW-w64

/// The usual installations of MinGW-w64 on Windows (MSYS2 and WinLibs).
pub(crate) fn mingw_install_dirs() -> Vec<PathBuf> {
    let drive = env_value("SystemDrive").unwrap_or_else(|| "C:".to_string());
    [
        r"msys64\mingw64",
        r"msys64\ucrt64",
        r"mingw64",
        r"msys64\clang64",
    ]
    .iter()
    .map(|dir| PathBuf::from(format!(r"{drive}\{dir}")))
    .collect()
}

/// The sysroot `candidate` names: itself or its `x86_64-w64-mingw32`
/// subdirectory, whichever holds `wanted`.
fn mingw_root_in(candidate: &Path, wanted: &str) -> Option<PathBuf> {
    [candidate.join(MINGW_TRIPLE), candidate.to_path_buf()]
        .into_iter()
        .find(|root| root.join(wanted).is_file())
}

/// The sysroot that `-isysroot` names for the headers.
pub(crate) fn mingw_headers_in(root: &Path) -> PathBuf {
    mingw_root_in(root, "include/_mingw.h").unwrap_or_else(|| root.to_path_buf())
}

/// Where a MinGW-w64 toolchain may be installed, in search order.
fn mingw_candidates() -> Vec<PathBuf> {
    let mut exes: Vec<PathBuf> = Vec::new();
    exes.extend(env_value("HCC_LD").and_then(|linker| on_path(&linker)));
    let mut names = vec![format!("{MINGW_TRIPLE}-gcc"), format!("{MINGW_TRIPLE}-ld")];
    if windows_host() {
        names.extend(["gcc", "ld"].map(str::to_string));
    }
    exes.extend(names.iter().filter_map(|name| on_path(name)));
    let mut candidates: Vec<PathBuf> = exes.iter().filter_map(|exe| prefix_of(exe)).collect();
    if windows_host() {
        candidates.extend(mingw_install_dirs());
    } else {
        candidates.push(Path::new("/usr").join(MINGW_TRIPLE));
    }
    candidates
}

/// The MinGW-w64 directory with `include/` on a Windows host, when
/// `-isysroot` names none.
pub(crate) fn default_mingw_headers() -> Option<PathBuf> {
    mingw_candidates()
        .iter()
        .find_map(|candidate| mingw_root_in(candidate, "include/_mingw.h"))
}

/// The compiler runtime linked after a MinGW-w64 program.
#[derive(Debug, Clone, PartialEq, Eq)]
enum MingwRuntime {
    /// GCC's directory with `crtbegin.o`, `crtend.o` and `libgcc.a`.
    Libgcc { dir: PathBuf, eh: bool },
    /// compiler-rt's builtins archive. `crtbegin.o` and `crtend.o` then
    /// come from MinGW-w64 itself.
    CompilerRt(PathBuf),
}

fn libgcc_in(prefix: &Path) -> Option<MingwRuntime> {
    versions_in(&prefix.join("lib").join("gcc").join(MINGW_TRIPLE))
        .into_iter()
        .find(|dir| {
            ["crtbegin.o", "crtend.o", "libgcc.a"]
                .iter()
                .all(|file| dir.join(file).is_file())
        })
        .map(|dir| MingwRuntime::Libgcc {
            eh: dir.join("libgcc_eh.a").is_file(),
            dir,
        })
}

#[derive(Debug, Clone)]
struct Mingw {
    /// The directory with `crt2.o` and the libraries.
    lib: PathBuf,
    runtime: MingwRuntime,
}

fn find_mingw(llvm_path: &Path, sysroot: Option<&Path>) -> Result<(String, Mingw), String> {
    const CRT: &str = "lib/crt2.o";
    let root = match sysroot {
        Some(given) => mingw_root_in(given, CRT).ok_or_else(|| {
            format!(
                "cannot find the MinGW-w64 start-up file crt2.o under {}",
                given.join("lib").display()
            )
        })?,
        None => mingw_candidates()
            .iter()
            .find_map(|candidate| mingw_root_in(candidate, CRT))
            .ok_or_else(|| {
                "cannot find the MinGW-w64 start-up files and libraries; install MinGW-w64 \
                 and put its bin directory on PATH, or name its root with -isysroot"
                    .to_string()
            })?,
    };
    // ROOT itself, or PREFIX when ROOT is PREFIX/x86_64-w64-mingw32.
    let mut prefixes = vec![root.clone()];
    if root.file_name().is_some_and(|name| name == MINGW_TRIPLE) {
        prefixes.extend(root.parent().map(Path::to_path_buf));
    }
    let runtime = prefixes
        .iter()
        .find_map(|prefix| libgcc_in(prefix))
        .or_else(|| {
            prefixes
                .iter()
                .cloned()
                .chain(llvm_prefixes(llvm_path))
                .find_map(|prefix| compiler_rt_in(&prefix, &COMPILER_RT_MINGW))
                .map(MingwRuntime::CompilerRt)
        })
        .ok_or_else(|| {
            format!(
                "cannot find a compiler runtime for MinGW-w64 at {} (libgcc under \
                 lib/gcc/{MINGW_TRIPLE}, or compiler-rt under lib/clang)",
                root.display()
            )
        })?;
    let prefixed = format!("{MINGW_TRIPLE}-ld");
    let mut names = vec![prefixed.as_str()];
    // On another host an unprefixed `ld` is that host's own linker.
    if windows_host() {
        match runtime {
            MingwRuntime::Libgcc { .. } => names.extend(["ld", "ld.lld"]),
            MingwRuntime::CompilerRt(_) => names.extend(["ld.lld", "ld"]),
        }
    }
    let linker = match env_value("HCC_LD") {
        Some(linker) => found(&linker)
            .ok_or_else(|| format!("cannot find the linker '{linker}' named by HCC_LD"))?,
        None => prefixes
            .iter()
            .find_map(|prefix| names.iter().find_map(|name| tool_in(prefix, name)))
            .or_else(|| names.iter().find_map(|name| found(name)))
            .or_else(|| found("ld.lld"))
            .ok_or_else(|| {
                format!(
                    "cannot find a MinGW-w64 linker ('{prefixed}' or 'ld.lld'); install \
                     MinGW-w64's binutils or LLD, or set HCC_LD to a linker's path"
                )
            })?,
    };
    let lib = root.join("lib");
    Ok((linker, Mingw { lib, runtime }))
}

fn joined(option: &str, value: &OsStr) -> OsString {
    let mut arg = OsString::from(option);
    arg.push(value);
    arg
}

impl Mingw {
    /// The GNU-style PE link line, which GNU ld and `ld.lld` both accept.
    fn link_args(&self, user: &UserLink, output: &str) -> Vec<OsString> {
        let mut args: Vec<OsString> = Vec::new();
        let mut push = |list: &[&str]| args.extend(list.iter().map(OsString::from));
        push(&["-m", "i386pep"]);
        push(&[if user.static_link {
            "-Bstatic"
        } else {
            "-Bdynamic"
        }]);
        if user.shared {
            push(&[
                "--shared",
                "-e",
                "DllMainCRTStartup",
                "--enable-auto-image-base",
            ]);
        }
        if user.export_dynamic {
            push(&["--export-all-symbols"]);
        }
        push(&["-o", output]);

        let crt = if user.shared { "dllcrt2.o" } else { "crt2.o" };
        args.push(self.lib.join(crt).into());
        let edge = |name: &str| -> Option<OsString> {
            match &self.runtime {
                MingwRuntime::Libgcc { dir, .. } => Some(dir.join(name).into()),
                MingwRuntime::CompilerRt(_) => {
                    let file = self.lib.join(name);
                    file.is_file().then(|| file.into())
                }
            }
        };
        args.extend(edge("crtbegin.o"));
        // The user's -L directories come before the system's.
        args.extend(user.dirs.iter().cloned());
        if let MingwRuntime::Libgcc { dir, .. } = &self.runtime {
            args.push(joined("-L", dir.as_os_str()));
        }
        args.push(joined("-L", self.lib.as_os_str()));
        args.extend(user.items.iter().cloned());
        if user.pthread {
            args.push("-lpthread".into());
        }
        // These libraries refer to one another, so the linker searches them
        // as a group. -lgcc takes the static libgcc.a, so the program does
        // not need GCC's libgcc DLL when it runs.
        args.extend(["--start-group", "-lmingw32"].map(OsString::from));
        match &self.runtime {
            MingwRuntime::Libgcc { eh, .. } => {
                args.push("-lgcc".into());
                if *eh {
                    args.push("-lgcc_eh".into());
                }
            }
            MingwRuntime::CompilerRt(file) => args.push(file.clone().into()),
        }
        args.extend(
            [
                "-lmoldname",
                "-lmingwex",
                "-lmsvcrt",
                "-lkernel32",
                "-ladvapi32",
                "-lshell32",
                "-luser32",
                "--end-group",
            ]
            .map(OsString::from),
        );
        args.extend(edge("crtend.o"));
        args
    }
}

// --------------------------------------------------------------------- MSVC

/// The Visual Studio C++ tools and the Windows SDK, found on disk when
/// the environment does not set `INCLUDE` or `LIB`.
#[derive(Debug, Clone)]
pub(crate) struct VisualStudio {
    /// `INSTALL/VC/Tools/MSVC/VERSION`.
    tools: PathBuf,
    /// `Windows Kits/10`.
    sdk: PathBuf,
    sdk_version: OsString,
}

impl VisualStudio {
    /// The newest installation on this Windows host.
    pub(crate) fn find() -> Option<VisualStudio> {
        static FOUND: std::sync::OnceLock<Option<VisualStudio>> = std::sync::OnceLock::new();
        if !windows_host() {
            return None;
        }
        FOUND.get_or_init(Self::search).clone()
    }

    fn search() -> Option<VisualStudio> {
        // Visual Studio's own locator, which it documents for this purpose.
        let programs = env_path("ProgramFiles(x86)")
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"));
        let vswhere = programs
            .join(r"Microsoft Visual Studio\Installer")
            .join("vswhere.exe");
        if !vswhere.is_file() {
            return None;
        }
        let output = Command::new(vswhere)
            .args([
                "-latest",
                "-products",
                "*",
                "-requires",
                "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                "-property",
                "installationPath",
                "-utf8",
            ])
            .output()
            .ok()
            .filter(|out| out.status.success())?;
        let install = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if install.is_empty() {
            return None;
        }
        let sdk = env_path("WindowsSdkDir").unwrap_or_else(|| programs.join(r"Windows Kits\10"));
        Self::at(Path::new(&install), &sdk)
    }

    fn at(install: &Path, sdk: &Path) -> Option<VisualStudio> {
        let tools = versions_in(&install.join("VC").join("Tools").join("MSVC"))
            .into_iter()
            .find(|dir| dir.join("lib").join("x64").join("libcmt.lib").is_file())?;
        let sdk_version = versions_in(&sdk.join("Lib"))
            .into_iter()
            .find(|dir| {
                dir.join("ucrt").join("x64").join("libucrt.lib").is_file()
                    && dir.join("um").join("x64").join("kernel32.lib").is_file()
            })?
            .file_name()?
            .to_os_string();
        Some(VisualStudio {
            tools,
            sdk: sdk.to_path_buf(),
            sdk_version,
        })
    }

    /// The C and C runtime header directories `vcvars64.bat` puts in
    /// `INCLUDE`.
    pub(crate) fn include_dirs(&self) -> Vec<PathBuf> {
        let sdk = self.sdk.join("Include").join(&self.sdk_version);
        let mut dirs = vec![self.tools.join("include")];
        dirs.extend(["ucrt", "um", "shared"].iter().map(|dir| sdk.join(dir)));
        dirs
    }

    /// The library directories `vcvars64.bat` puts in `LIB`.
    fn lib_dirs(&self) -> Vec<PathBuf> {
        let sdk = self.sdk.join("Lib").join(&self.sdk_version);
        vec![
            self.tools.join("lib").join("x64"),
            sdk.join("ucrt").join("x64"),
            sdk.join("um").join("x64"),
        ]
    }

    fn linker(&self) -> PathBuf {
        ["bin", "Hostx64", "x64", "link.exe"]
            .iter()
            .fold(self.tools.clone(), |dir, part| dir.join(part))
    }
}

/// The directories of a `LIB` list. Windows separates them with `;`; on
/// other hosts `:` also works.
fn split_list(list: &OsStr) -> Vec<PathBuf> {
    let list = list.to_string_lossy();
    let separator = if windows_host() || list.contains(';') {
        ';'
    } else {
        ':'
    };
    list.split(separator)
        .map(|part| part.trim().trim_matches('"'))
        .filter(|part| !part.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Whether `link.exe` at `path` is Microsoft's linker and not the POSIX
/// `link` command that Git for Windows installs: Microsoft's sits beside
/// other C++ tools.
fn is_msvc_linker(path: &Path) -> bool {
    path.parent().is_some_and(|dir| {
        ["cl.exe", "lib.exe", "dumpbin.exe"]
            .iter()
            .any(|sibling| dir.join(sibling).is_file())
    })
}

fn find_msvc_linker(llvm_path: &Path) -> Result<String, String> {
    if let Some(linker) = env_value("HCC_LD") {
        return found(&linker)
            .ok_or_else(|| format!("cannot find the linker '{linker}' named by HCC_LD"));
    }
    if windows_host() {
        let list = std::env::var_os("PATH").unwrap_or_default();
        let microsoft = std::env::split_paths(&list)
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(|dir| dir.join("link.exe"))
            .find(|path| path.is_file() && is_msvc_linker(path))
            .or_else(|| {
                VisualStudio::find()
                    .map(|vs| vs.linker())
                    .filter(|path| path.is_file())
            });
        if let Some(path) = microsoft {
            return Ok(text(&path));
        }
    }
    found("lld-link")
        .or_else(|| {
            llvm_prefixes(llvm_path)
                .iter()
                .find_map(|prefix| tool_in(prefix, "lld-link"))
        })
        .ok_or_else(|| {
            "cannot find an MSVC-style linker ('link.exe' or 'lld-link'); install the Visual \
             Studio C++ build tools or LLD, or set HCC_LD to a linker's path"
                .to_string()
        })
}

#[derive(Debug, Clone)]
struct Msvc {
    dirs: Vec<PathBuf>,
    /// compiler-rt's builtins, when an LLVM installation has them.
    runtime: Option<PathBuf>,
}

fn find_msvc(llvm_path: &Path, sysroot: Option<&Path>) -> Result<(String, Msvc), String> {
    let dirs = if let Some(root) = sysroot {
        vec![root.join("lib")]
    } else if let Some(list) = std::env::var_os("LIB").filter(|list| !list.is_empty()) {
        split_list(&list)
    } else {
        VisualStudio::find()
            .map(|vs| vs.lib_dirs())
            .unwrap_or_default()
    };
    for needed in ["libcmt.lib", "kernel32.lib"] {
        if !dirs.iter().any(|dir| dir.join(needed).is_file()) {
            return Err(format!(
                "cannot find the MSVC library {needed}; install the Visual Studio C++ build \
                 tools and the Windows SDK, or set LIB to their library directories"
            ));
        }
    }
    let linker = find_msvc_linker(llvm_path)?;
    let mut prefixes = llvm_prefixes(llvm_path);
    prefixes.extend(prefix_of(Path::new(&linker)));
    let runtime = prefixes
        .iter()
        .find_map(|prefix| compiler_rt_in(prefix, &COMPILER_RT_MSVC));
    Ok((linker, Msvc { dirs, runtime }))
}

/// One of the user's link items in `link.exe` syntax.
fn msvc_item(item: &OsString) -> Option<OsString> {
    let spelled = item.to_string_lossy();
    let Some(name) = spelled.strip_prefix("-l") else {
        return Some(item.clone());
    };
    // The mathematics functions are inside Microsoft's C runtime.
    if name == "m" {
        return None;
    }
    if name.to_ascii_lowercase().ends_with(".lib") {
        return Some(name.into());
    }
    Some(format!("{name}.lib").into())
}

impl Msvc {
    /// The command line for `link.exe` or `lld-link`.
    fn link_args(&self, user: &UserLink, output: &str) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec![
            "/NOLOGO".into(),
            "/MACHINE:X64".into(),
            joined("/OUT:", output.as_ref()),
            // Leave no incremental-linking state file beside the output.
            "/INCREMENTAL:NO".into(),
            // The statically linked C runtime (cl's /MT), which also brings
            // in the start-up code that calls main.
            "/DEFAULTLIB:libcmt".into(),
            "/DEFAULTLIB:oldnames".into(),
            // Microsoft documents this library for code that calls the
            // printf family without including <stdio.h>.
            "/DEFAULTLIB:legacy_stdio_definitions".into(),
            "/DEFAULTLIB:kernel32".into(),
        ];
        if user.shared {
            args.push("/DLL".into());
        }
        for dir in &user.dirs {
            let spelled = dir.to_string_lossy();
            let dir = spelled.strip_prefix("-L").unwrap_or(&spelled);
            args.push(joined("/LIBPATH:", dir.as_ref()));
        }
        args.extend(
            self.dirs
                .iter()
                .map(|dir| joined("/LIBPATH:", dir.as_os_str())),
        );
        args.extend(user.items.iter().filter_map(msvc_item));
        args.extend(self.runtime.iter().map(OsString::from));
        args
    }
}

// ------------------------------------------------------------------- shared

#[derive(Debug, Clone)]
enum Kind {
    Mingw(Mingw),
    Msvc(Msvc),
}

/// The linker and libraries for one Windows x64 target.
#[derive(Debug, Clone)]
pub(crate) struct Coff {
    linker: String,
    kind: Kind,
}

impl Coff {
    pub(crate) fn find(
        llvm_path: &Path,
        target: Target,
        sysroot: Option<&Path>,
    ) -> Result<Coff, String> {
        if target.is_msvc() {
            let (linker, msvc) = find_msvc(llvm_path, sysroot)?;
            Ok(Coff {
                linker,
                kind: Kind::Msvc(msvc),
            })
        } else {
            let (linker, mingw) = find_mingw(llvm_path, sysroot)?;
            Ok(Coff {
                linker,
                kind: Kind::Mingw(mingw),
            })
        }
    }

    pub(crate) fn linker(&self) -> &str {
        &self.linker
    }

    /// Refuses an option this toolchain's linker has no counterpart for.
    pub(crate) fn check(&self, user: &UserLink) -> Result<(), String> {
        if matches!(self.kind, Kind::Msvc(_)) && user.export_dynamic {
            return Err(
                "-rdynamic is not supported for the MSVC target, whose linker cannot export \
                 every symbol; export each one with -Wl,/EXPORT:NAME"
                    .to_string(),
            );
        }
        Ok(())
    }

    pub(crate) fn link_args(&self, user: &UserLink, output: &str) -> Vec<OsString> {
        match &self.kind {
            Kind::Mingw(mingw) => mingw.link_args(user, output),
            Kind::Msvc(msvc) => msvc.link_args(user, output),
        }
    }

    /// The command that runs the linker. On Windows the linker's own
    /// directory goes first on its PATH, where a MinGW-w64 linker keeps
    /// the DLLs it needs.
    pub(crate) fn command(&self) -> Command {
        let mut command = Command::new(&self.linker);
        if windows_host() {
            if let Some(dir) = Path::new(&self.linker)
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
            {
                let list = std::env::var_os("PATH").unwrap_or_default();
                let dirs = std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&list));
                if let Ok(path) = std::env::join_paths(dirs) {
                    command.env("PATH", path);
                }
            }
        }
        command
    }
}

/// An LLVM module that holds only the assembly text `source` (module-level
/// inline assembly in the LLVM LangRef), which the LLVM library's assembler
/// turns into an object. LLVM's own assembly output for Windows defines the
/// symbol `@feat.00`, which LLVM also defines for a module, so that line
/// is left out or LLVM 23 and later refuse it.
pub(crate) fn assembly_module(source: &[u8]) -> String {
    use std::fmt::Write;
    let mut module = String::with_capacity(source.len() * 2);
    for line in source.split(|&byte| byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.trim_ascii_start().starts_with(b"@feat.00") {
            continue;
        }
        module.push_str("module asm \"");
        for &byte in line {
            if (0x20..0x7f).contains(&byte) && byte != b'"' && byte != b'\\' {
                module.push(char::from(byte));
            } else {
                let _ = write!(module, "\\{byte:02X}");
            }
        }
        module.push_str("\"\n");
    }
    module
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(args: Vec<OsString>) -> String {
        args.iter()
            .map(|arg| arg.to_string_lossy().replace('\\', "/"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn items(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn mingw_link_line() {
        let coff = Coff {
            linker: "ld".into(),
            kind: Kind::Mingw(Mingw {
                lib: "/m/lib".into(),
                runtime: MingwRuntime::Libgcc {
                    dir: "/g".into(),
                    eh: true,
                },
            }),
        };
        assert_eq!(coff.linker(), "ld");
        let user = UserLink {
            dirs: items(&["-Lmine"]),
            items: items(&["a.o", "-lz"]),
            ..UserLink::default()
        };
        assert_eq!(
            line(coff.link_args(&user, "a.exe")),
            "-m i386pep -Bdynamic -o a.exe /m/lib/crt2.o /g/crtbegin.o -Lmine -L/g -L/m/lib \
             a.o -lz --start-group -lmingw32 -lgcc -lgcc_eh -lmoldname -lmingwex -lmsvcrt \
             -lkernel32 -ladvapi32 -lshell32 -luser32 --end-group /g/crtend.o"
        );
        let user = UserLink {
            shared: true,
            pthread: true,
            export_dynamic: true,
            ..UserLink::default()
        };
        assert!(coff.check(&user).is_ok());
        let dll = line(coff.link_args(&user, "a.dll"));
        assert!(dll.contains("--shared -e DllMainCRTStartup --enable-auto-image-base"));
        assert!(dll.contains("--export-all-symbols"));
        assert!(dll.contains("/m/lib/dllcrt2.o"));
        assert!(dll.contains("-lpthread --start-group"));
        let rt = Mingw {
            lib: "/nonexistent-mingw/lib".into(),
            runtime: MingwRuntime::CompilerRt("/rt/b.a".into()),
        };
        let user = UserLink {
            static_link: true,
            ..UserLink::default()
        };
        let fixed = line(rt.link_args(&user, "a.exe"));
        assert!(fixed.starts_with("-m i386pep -Bstatic -o a.exe /nonexistent-mingw/lib/crt2.o"));
        assert!(fixed.contains("-lmingw32 /rt/b.a -lmoldname"));
    }

    #[test]
    fn msvc_link_line() {
        let coff = Coff {
            linker: "link.exe".into(),
            kind: Kind::Msvc(Msvc {
                dirs: vec!["sdk".into()],
                runtime: Some("rt.lib".into()),
            }),
        };
        let user = UserLink {
            dirs: items(&["-Lmine"]),
            items: items(&["a.obj", "-lm", "-luser32", "-lgdi32.lib", "/EXPORT:f"]),
            ..UserLink::default()
        };
        assert!(coff.check(&user).is_ok());
        assert_eq!(
            line(coff.link_args(&user, "a.exe")),
            "/NOLOGO /MACHINE:X64 /OUT:a.exe /INCREMENTAL:NO /DEFAULTLIB:libcmt \
             /DEFAULTLIB:oldnames /DEFAULTLIB:legacy_stdio_definitions /DEFAULTLIB:kernel32 \
             /LIBPATH:mine /LIBPATH:sdk a.obj user32.lib gdi32.lib /EXPORT:f rt.lib"
        );
        let shared = UserLink {
            shared: true,
            ..UserLink::default()
        };
        assert!(line(coff.link_args(&shared, "a.dll")).contains("/DLL"));
        let rdynamic = UserLink {
            export_dynamic: true,
            ..UserLink::default()
        };
        assert!(coff.check(&rdynamic).unwrap_err().contains("/EXPORT:"));
    }

    #[test]
    fn layouts_on_disk() {
        let base = std::env::temp_dir().join(format!("hcc-coff-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let touch = |file: &str| {
            let path = base.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        };
        touch("m/x86_64-w64-mingw32/lib/crt2.o");
        for version in ["9.3.0", "14.2.0"] {
            for file in ["crtbegin.o", "crtend.o", "libgcc.a"] {
                touch(&format!("m/lib/gcc/x86_64-w64-mingw32/{version}/{file}"));
            }
        }
        assert_eq!(
            mingw_root_in(&base.join("m"), "lib/crt2.o"),
            Some(base.join("m").join(MINGW_TRIPLE))
        );
        match libgcc_in(&base.join("m")) {
            Some(MingwRuntime::Libgcc { dir, eh }) => {
                assert!(dir.ends_with("14.2.0") && !eh);
            }
            other => panic!("{other:?}"),
        }
        touch("l/lib/clang/20/lib/windows/clang_rt.builtins-x86_64.lib");
        assert!(compiler_rt_in(&base.join("l"), &COMPILER_RT_MSVC).is_some());
        assert!(compiler_rt_in(&base.join("l"), &COMPILER_RT_MINGW).is_none());

        touch("vs/VC/Tools/MSVC/14.44.35207/lib/x64/libcmt.lib");
        touch("vs/VC/Tools/MSVC/14.9.1/lib/x64/libcmt.lib");
        touch("kit/Lib/10.0.26100.0/ucrt/x64/libucrt.lib");
        touch("kit/Lib/10.0.26100.0/um/x64/kernel32.lib");
        touch("kit/Lib/10.0.99999.0/um/x64/other.lib");
        let vs = VisualStudio::at(&base.join("vs"), &base.join("kit")).unwrap();
        assert!(vs.tools.ends_with("14.44.35207"));
        assert_eq!(vs.sdk_version, "10.0.26100.0");
        assert_eq!(vs.include_dirs().len(), 4);
        assert!(vs.lib_dirs()[1].ends_with(Path::new("ucrt").join("x64")));
        assert!(vs.linker().ends_with("link.exe"));

        touch("git/link.exe");
        touch("vc/link.exe");
        touch("vc/cl.exe");
        assert!(!is_msvc_linker(&base.join("git/link.exe")));
        assert!(is_msvc_linker(&base.join("vc/link.exe")));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn lists_and_assembly_text() {
        assert_eq!(
            split_list("one;\"two three\";;".as_ref()),
            vec![PathBuf::from("one"), PathBuf::from("two three")]
        );
        assert_eq!(plain_path(Path::new(r"\\?\C:\x")), PathBuf::from(r"C:\x"));
        assert_eq!(
            assembly_module(b"@feat.00 = 0\n\tnop\r\n.ascii \"a\\n\""),
            "module asm \"\\09nop\"\nmodule asm \".ascii \\22a\\5Cn\\22\"\n"
        );
    }
}
