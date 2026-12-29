//! The LLVM library, loaded at run time and called through its C API
//! (PLAN.md step 21, docs/LLVM_LIBRARY.md).
//!
//! hcc has no crates.io dependencies and is not linked against LLVM. When
//! a command needs machine code, this module opens the shared library
//! `libLLVM` (version 18 or newer) with `dlopen` and looks up the few
//! C API functions it uses. The signatures are those of the official
//! LLVM-C API reference (llvm.org/doxygen, "LLVM-C: C interface to LLVM").
//!
//! One module goes through four steps: parse the IR, verify it, run the
//! optimisation pipeline `default<O#>` (the pipeline names `opt` takes),
//! and have a target machine emit an object file or assembly.

use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The oldest LLVM whose x86-64 back end places an `i128` argument as
/// the System V ABI requires (see README.md).
pub(crate) const MIN_LLVM_MAJOR: u32 = 18;

/// The newest major version looked for by directory name.
#[cfg(not(windows))]
const MAX_LLVM_MAJOR: u32 = 40;

/// An optimisation level, as `-O` names it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Level {
    #[default]
    O0,
    O1,
    O2,
    O3,
    Os,
    Oz,
}

impl Level {
    /// The level an `-O` option names; `-O` alone is `-O1`.
    pub(crate) fn parse(arg: &str) -> Option<Level> {
        Some(match arg {
            "-O0" => Level::O0,
            "-O" | "-O1" => Level::O1,
            "-O2" => Level::O2,
            "-O3" => Level::O3,
            "-Os" => Level::Os,
            "-Oz" => Level::Oz,
            _ => return None,
        })
    }

    /// The default pipeline for this level, in `opt -passes=` syntax.
    /// LLVM 21+ removed `default<Os>` and `default<Oz>` in favour of
    /// `default<O2>` with the `optsize` / `minsize` function attributes,
    /// which every LLVM from 18 onward supports.
    fn pipeline(self) -> &'static CStr {
        match self {
            Level::O0 => c"default<O0>",
            Level::O1 => c"default<O1>",
            Level::O2 | Level::Os | Level::Oz => c"default<O2>",
            Level::O3 => c"default<O3>",
        }
    }

    /// Size-optimisation function attributes added to defined functions
    /// before running the pipeline.
    fn size_attrs(self) -> &'static [&'static str] {
        match self {
            Level::Os => &["optsize"],
            Level::Oz => &["optsize", "minsize"],
            Level::O0 | Level::O1 | Level::O2 | Level::O3 => &[],
        }
    }

    /// The `LLVMCodeGenOptLevel` for this level.
    fn codegen(self) -> c_uint {
        match self {
            // LLVMCodeGenLevelNone, Less, Default and Aggressive.
            Level::O0 => 0,
            Level::O1 => 1,
            Level::O2 | Level::Os | Level::Oz => 2,
            Level::O3 => 3,
        }
    }

    /// Whether loops are unrolled: from `-O2` up, as Clang's driver does
    /// (observed with `clang -O1 -funroll-loops` as a black box).
    fn unroll(self) -> bool {
        !matches!(self, Level::O0 | Level::O1)
    }

    /// Whether loops and straight-line code are vectorised.
    fn vectorise(self) -> (bool, bool) {
        match self {
            Level::O0 | Level::O1 => (false, false),
            Level::O2 | Level::O3 | Level::Os => (true, true),
            Level::Oz => (false, true),
        }
    }
}

/// What the target machine writes (`LLVMCodeGenFileType`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FileType {
    Assembly,
    Object,
}

const RELOC_PIC: c_uint = 2; // LLVMRelocPIC
const CODE_MODEL_DEFAULT: c_uint = 0; // LLVMCodeModelDefault
const RETURN_STATUS: c_uint = 2; // LLVMReturnStatusAction
const SEVERITY_ERROR: c_uint = 0; // LLVMDSError
const ATTR_FUNCTION_INDEX: c_uint = u32::MAX; // LLVMAttributeFunctionIndex

/// An opaque LLVM-C reference (`LLVMContextRef`, `LLVMModuleRef`, ...).
type Ref = *mut c_void;
type DiagnosticHandler = extern "C" fn(Ref, *mut c_void);

/// Declares the table of C API functions and loads each by name.
macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Api {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
        }

        impl Api {
            fn load(library: &Library) -> Result<Api, String> {
                Ok(Api {
                    $($name: {
                        let symbol = library.symbol(concat!(stringify!($name), "\0"))?;
                        // SAFETY: `symbol` is the address of the LLVM-C function of
                        // this name, whose C signature is the one declared here.
                        unsafe {
                            std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(symbol)
                        }
                    },)*
                })
            }
        }
    };
}

api! {
    LLVMGetVersion: fn(*mut c_uint, *mut c_uint, *mut c_uint);
    LLVMDisposeMessage: fn(*mut c_char);
    LLVMContextCreate: fn() -> Ref;
    LLVMContextDispose: fn(Ref);
    LLVMContextSetDiagnosticHandler: fn(Ref, DiagnosticHandler, *mut c_void);
    LLVMGetDiagInfoDescription: fn(Ref) -> *mut c_char;
    LLVMGetDiagInfoSeverity: fn(Ref) -> c_uint;
    LLVMCreateMemoryBufferWithMemoryRangeCopy: fn(*const c_char, usize, *const c_char) -> Ref;
    LLVMGetBufferStart: fn(Ref) -> *const c_char;
    LLVMGetBufferSize: fn(Ref) -> usize;
    LLVMDisposeMemoryBuffer: fn(Ref);
    LLVMParseIRInContext: fn(Ref, Ref, *mut Ref, *mut *mut c_char) -> c_int;
    LLVMDisposeModule: fn(Ref);
    LLVMVerifyModule: fn(Ref, c_uint, *mut *mut c_char) -> c_int;
    LLVMGetFirstFunction: fn(Ref) -> Ref;
    LLVMGetNextFunction: fn(Ref) -> Ref;
    LLVMIsDeclaration: fn(Ref) -> c_int;
    LLVMGetEnumAttributeKindForName: fn(*const c_char, usize) -> c_uint;
    LLVMCreateEnumAttribute: fn(Ref, c_uint, u64) -> Ref;
    LLVMAddAttributeAtIndex: fn(Ref, c_uint, Ref);
    LLVMGetEnumAttributeAtIndex: fn(Ref, c_uint, c_uint) -> Ref;
    LLVMSetTarget: fn(Ref, *const c_char);
    LLVMGetDataLayoutStr: fn(Ref) -> *const c_char;
    LLVMSetModuleDataLayout: fn(Ref, Ref);
    LLVMGetTargetFromTriple: fn(*const c_char, *mut Ref, *mut *mut c_char) -> c_int;
    LLVMCreateTargetMachine: fn(Ref, *const c_char, *const c_char, *const c_char, c_uint, c_uint, c_uint) -> Ref;
    LLVMDisposeTargetMachine: fn(Ref);
    LLVMCreateTargetDataLayout: fn(Ref) -> Ref;
    LLVMDisposeTargetData: fn(Ref);
    LLVMTargetMachineEmitToMemoryBuffer: fn(Ref, Ref, c_uint, *mut *mut c_char, *mut Ref) -> c_int;
    LLVMCreatePassBuilderOptions: fn() -> Ref;
    LLVMDisposePassBuilderOptions: fn(Ref);
    LLVMPassBuilderOptionsSetLoopUnrolling: fn(Ref, c_int);
    LLVMPassBuilderOptionsSetLoopVectorization: fn(Ref, c_int);
    LLVMPassBuilderOptionsSetLoopInterleaving: fn(Ref, c_int);
    LLVMPassBuilderOptionsSetSLPVectorization: fn(Ref, c_int);
    LLVMRunPasses: fn(Ref, *const c_char, Ref, Ref) -> Ref;
    LLVMGetErrorMessage: fn(Ref) -> *mut c_char;
    LLVMDisposeErrorMessage: fn(*mut c_char);
}

/// A shared library opened with `dlopen`, or with `LoadLibraryExW` on
/// Windows. It is never closed: LLVM keeps process-wide state, and the
/// library lives as long as the process.
struct Library {
    #[cfg_attr(not(any(unix, windows)), allow(dead_code))]
    handle: *mut c_void,
    #[cfg_attr(not(any(unix, windows)), allow(dead_code))]
    name: String,
}

#[cfg(windows)]
mod win {
    use std::ffi::{c_char, c_void};

    /// Search the loaded DLL's own directory for the DLLs it depends on.
    pub const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;
    /// SEM_FAILCRITICALERRORS and SEM_NOOPENFILEERRORBOX: report a broken
    /// library as an error instead of showing a dialog box.
    pub const QUIET_ERRORS: u32 = 0x0001 | 0x8000;

    #[link(name = "kernel32")]
    extern "system" {
        pub fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        pub fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
        pub fn SetThreadErrorMode(mode: u32, old: *mut u32) -> i32;
    }
}

#[cfg(unix)]
mod dl {
    use std::ffi::{c_char, c_int, c_void};

    pub const RTLD_NOW: c_int = 2;

    #[cfg_attr(all(target_os = "linux", target_env = "gnu"), link(name = "dl"))]
    extern "C" {
        pub fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        pub fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        pub fn dlerror() -> *mut c_char;
    }
}

impl Library {
    #[cfg(unix)]
    fn open(name: &str) -> Result<Library, String> {
        let c_name = CString::new(name).map_err(|_| format!("invalid library name '{name}'"))?;
        // SAFETY: `c_name` is a NUL-terminated string that outlives the call.
        let handle = unsafe { dl::dlopen(c_name.as_ptr(), dl::RTLD_NOW) };
        if handle.is_null() {
            // SAFETY: dlerror returns null or a NUL-terminated message.
            let message = unsafe {
                let text = dl::dlerror();
                if text.is_null() {
                    "unknown error".to_string()
                } else {
                    CStr::from_ptr(text).to_string_lossy().into_owned()
                }
            };
            return Err(message);
        }
        Ok(Library {
            handle,
            name: name.to_string(),
        })
    }

    #[cfg(windows)]
    fn open(name: &str) -> Result<Library, String> {
        use std::os::windows::ffi::OsStrExt;
        // LOAD_WITH_ALTERED_SEARCH_PATH needs a full path with backslashes.
        let path = std::path::absolute(name).map_err(|err| err.to_string())?;
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(format!("invalid library name '{name}'"));
        }
        wide.push(0);
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the
        // call, the reserved handle is null, and `old` is valid for writes.
        // The previous error mode is restored before returning.
        let (handle, error) = unsafe {
            let mut old = 0;
            let changed = win::SetThreadErrorMode(win::QUIET_ERRORS, &mut old) != 0;
            let handle = win::LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                win::LOAD_WITH_ALTERED_SEARCH_PATH,
            );
            let error = std::io::Error::last_os_error();
            if changed {
                win::SetThreadErrorMode(old, std::ptr::null_mut());
            }
            (handle, error)
        };
        if handle.is_null() {
            return Err(error.to_string());
        }
        Ok(Library {
            handle,
            name: name.to_string(),
        })
    }

    /// The address of `name`, which ends in a NUL.
    #[cfg(windows)]
    fn symbol(&self, name: &str) -> Result<*mut c_void, String> {
        // SAFETY: `handle` came from LoadLibraryExW and `name` is
        // NUL-terminated.
        let address = unsafe { win::GetProcAddress(self.handle, name.as_ptr().cast()) };
        if address.is_null() {
            Err(format!(
                "{} has no {}",
                self.name,
                name.trim_end_matches('\0')
            ))
        } else {
            Ok(address)
        }
    }

    #[cfg(not(any(unix, windows)))]
    fn open(_name: &str) -> Result<Library, String> {
        Err("loading libLLVM is not supported on this host yet".to_string())
    }

    /// The address of `name`, which ends in a NUL.
    #[cfg(unix)]
    fn symbol(&self, name: &str) -> Result<*mut c_void, String> {
        // SAFETY: `handle` came from dlopen and `name` is NUL-terminated.
        let address = unsafe { dl::dlsym(self.handle, name.as_ptr().cast()) };
        if address.is_null() {
            Err(format!(
                "{} has no {}",
                self.name,
                name.trim_end_matches('\0')
            ))
        } else {
            Ok(address)
        }
    }

    #[cfg(not(any(unix, windows)))]
    fn symbol(&self, _name: &str) -> Result<*mut c_void, String> {
        Err("loading libLLVM is not supported on this host yet".to_string())
    }
}

/// An architecture the LLVM library generates code for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    const ALL: [Arch; 2] = [Arch::X86_64, Arch::Aarch64];

    /// The architecture of an LLVM target triple.
    fn of_triple(triple: &str) -> Option<Arch> {
        match triple.split('-').next()? {
            "x86_64" => Some(Arch::X86_64),
            // Apple names its 64-bit Arm architecture `arm64`.
            "aarch64" | "arm64" => Some(Arch::Aarch64),
            _ => None,
        }
    }

    /// The name in LLVM's `LLVMInitialize<Name>Target` functions.
    fn llvm_name(self) -> &'static str {
        match self {
            Arch::X86_64 => "X86",
            Arch::Aarch64 => "AArch64",
        }
    }

    /// The baseline CPU: the generic x86-64 or Armv8-A processor.
    fn cpu(self) -> &'static CStr {
        match self {
            Arch::X86_64 => c"x86-64",
            Arch::Aarch64 => c"generic",
        }
    }
}

/// Registers `arch` with LLVM. False when this libLLVM was built without
/// it.
fn initialise(library: &Library, arch: Arch) -> bool {
    let mut initialisers = Vec::new();
    for part in [
        "TargetInfo",
        "Target",
        "TargetMC",
        "AsmPrinter",
        "AsmParser",
    ] {
        let name = format!("LLVMInitialize{}{part}\0", arch.llvm_name());
        match library.symbol(&name) {
            Ok(symbol) => initialisers.push(symbol),
            Err(_) => return false,
        }
    }
    for symbol in initialisers {
        // SAFETY: each symbol is an LLVM-C target initialiser, which takes
        // no arguments and returns nothing. They run once per library,
        // inside `llvm`'s OnceLock, before any target is used.
        unsafe {
            let initialise = std::mem::transmute::<*mut c_void, unsafe extern "C" fn()>(symbol);
            initialise();
        }
    }
    true
}

/// The loaded LLVM library.
pub(crate) struct Llvm {
    api: Api,
    /// The architectures this library can generate code for.
    archs: Vec<Arch>,
    /// The library's path, as it was opened.
    pub(crate) path: PathBuf,
    /// Major, minor and patch version.
    pub(crate) version: (u32, u32, u32),
}

/// The process's LLVM library, loaded on first use. The error says why
/// none could be used.
pub(crate) fn llvm() -> Result<&'static Llvm, &'static str> {
    static LLVM: OnceLock<Result<Llvm, String>> = OnceLock::new();
    LLVM.get_or_init(load).as_ref().map_err(String::as_str)
}

fn load() -> Result<Llvm, String> {
    if let Some(path) = std::env::var_os("HCC_LLVM").filter(|path| !path.is_empty()) {
        let path = path.to_string_lossy().into_owned();
        return open(&path)
            .map_err(|err| format!("cannot use libLLVM from HCC_LLVM={path}: {err}"));
    }
    if let Some(path) = bundled_library() {
        // An archive's own library is used or reported, so a damaged
        // installation does not quietly run on another LLVM.
        return open(&path).map_err(|err| format!("cannot use the bundled libLLVM {path}: {err}"));
    }
    let mut seen = Vec::new();
    #[cfg(windows)]
    let mut candidates = candidates(&windows_search_dirs());
    #[cfg(not(windows))]
    let mut candidates = candidates(&search_dirs());
    if cfg!(target_os = "macos") {
        // The dynamic linker's own search, for a libLLVM installed elsewhere.
        candidates.push("libLLVM.dylib".to_string());
    }
    for candidate in candidates {
        match open(&candidate) {
            Ok(llvm) => return Ok(llvm),
            Err(err) => seen.push(format!("{candidate}: {err}")),
        }
    }
    let detail = if seen.is_empty() {
        String::new()
    } else {
        format!(" ({})", seen.join("; "))
    };
    if cfg!(windows) {
        return Err(format!(
            "cannot find the LLVM library {MIN_LLVM_MAJOR} or newer (LLVM-C.dll or \
             libLLVM-N.dll){detail}; install LLVM, or MSYS2's llvm-libs package, or set \
             HCC_LLVM to its path"
        ));
    }
    Err(format!(
        "cannot find libLLVM {MIN_LLVM_MAJOR} or newer{detail}; install the LLVM shared \
         library (for example libllvm{MIN_LLVM_MAJOR}, or Homebrew's llvm on macOS)          or set HCC_LLVM to its path"
    ))
}

/// The libLLVM that a release archive ships in `lib/llvm` beside the
/// `bin` directory holding hcc (`scripts/bundle_llvm.py`). It keeps
/// LLVM's own layout, so its compiler-rt is found under `lib/clang`.
pub(crate) fn bundled_library() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    // macOS reports the path hcc was started by, which may be a link.
    let exe = if cfg!(windows) {
        exe
    } else {
        std::fs::canonicalize(&exe).unwrap_or(exe)
    };
    let bin = exe.parent()?;
    if !bin.file_name()?.eq_ignore_ascii_case("bin") {
        return None;
    }
    let sub = if cfg!(windows) { "bin" } else { "lib" };
    let dir = bin.parent()?.join("lib").join("llvm").join(sub);
    candidates(&[dir]).into_iter().next()
}

fn open(name: &str) -> Result<Llvm, String> {
    let library = Library::open(name)?;
    let api = Api::load(&library)?;
    let (mut major, mut minor, mut patch) = (0, 0, 0);
    // SAFETY: the three pointers are valid for writes.
    unsafe { (api.LLVMGetVersion)(&mut major, &mut minor, &mut patch) };
    if major < MIN_LLVM_MAJOR {
        return Err(format!(
            "LLVM {major}.{minor}.{patch} is too old; {MIN_LLVM_MAJOR} or newer is needed"
        ));
    }
    let archs = Arch::ALL
        .into_iter()
        .filter(|&arch| initialise(&library, arch))
        .collect();
    Ok(Llvm {
        api,
        archs,
        path: PathBuf::from(name),
        version: (major, minor, patch),
    })
}

/// Directories where distributions install libLLVM.
#[cfg(not(windows))]
fn search_dirs() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        return macos_search_dirs();
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("LD_LIBRARY_PATH")
        .map(|list| std::env::split_paths(&list).collect())
        .unwrap_or_default();
    dirs.retain(|dir| !dir.as_os_str().is_empty());
    // libLLVM runs in this process, so it is the host's architecture.
    let multiarch = format!("{}-linux-gnu", std::env::consts::ARCH);
    dirs.push(format!("/usr/lib/{multiarch}").into());
    dirs.push(format!("/lib/{multiarch}").into());
    for dir in [
        "/usr/local/lib",
        "/usr/local/lib64",
        "/usr/lib64",
        "/usr/lib",
    ] {
        dirs.push(dir.into());
    }
    for major in (MIN_LLVM_MAJOR..=MAX_LLVM_MAJOR).rev() {
        dirs.push(format!("/usr/lib/llvm-{major}/lib").into());
        dirs.push(format!("/usr/lib64/llvm{major}/lib64").into());
        dirs.push(format!("/usr/lib/llvm{major}/lib").into());
        dirs.push(format!("/opt/llvm-{major}/lib").into());
    }
    dirs
}

/// Directories where libLLVM is installed on macOS. Apple's Xcode and
/// Command Line Tools do not ship a public libLLVM, so the usual source
/// is Homebrew's LLVM (`llvm` or a versioned `llvm@N`), in its prefix
/// for Apple Silicon (`/opt/homebrew`) or for Intel (`/usr/local`).
#[cfg(not(windows))]
fn macos_search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = ["DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH"]
        .iter()
        .filter_map(std::env::var_os)
        .flat_map(|list| std::env::split_paths(&list).collect::<Vec<_>>())
        .collect();
    dirs.retain(|dir| !dir.as_os_str().is_empty());
    for prefix in ["/opt/homebrew", "/usr/local"] {
        dirs.push(format!("{prefix}/opt/llvm/lib").into());
        for major in (MIN_LLVM_MAJOR..=MAX_LLVM_MAJOR).rev() {
            dirs.push(format!("{prefix}/opt/llvm@{major}/lib").into());
        }
        dirs.push(format!("{prefix}/lib").into());
    }
    dirs
}

/// Directories where the LLVM library is installed on Windows: the
/// absolute directories on `PATH` (Windows' own search order for DLLs,
/// after the directory of hcc itself, without the current directory), the
/// official LLVM installation, and the MSYS2
/// environments that ship `libLLVM-N.dll`.
#[cfg(windows)]
fn windows_search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        dirs.extend(exe.parent().map(Path::to_path_buf));
    }
    if let Some(list) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&list).filter(|dir| dir.is_absolute()));
    }
    dirs.push(crate::link_coff::llvm_install_dir().join("bin"));
    dirs.extend(
        crate::link_coff::mingw_install_dirs()
            .into_iter()
            .map(|dir| dir.join("bin")),
    );
    let mut unique = Vec::new();
    for dir in dirs {
        if !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    unique
}

/// The version in the name of an LLVM DLL on Windows: `LLVM-C.dll` (the
/// official build), `libLLVM-N.dll` (MSYS2), `LLVM.dll` or `libLLVM.dll`.
#[cfg(any(windows, test))]
fn windows_library_version(file: &str) -> Option<Option<u32>> {
    let lower = file.to_ascii_lowercase();
    let stem = lower.strip_suffix(".dll")?;
    if matches!(stem, "llvm-c" | "llvm" | "libllvm") {
        return Some(None);
    }
    let version = stem.strip_prefix("libllvm-")?;
    if version.is_empty() || !version.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    version.split('.').next()?.parse().ok().map(Some)
}

/// The major version in a libLLVM file name: `libLLVM.so.19.1`,
/// `libLLVM-19.so`, `libLLVM.so.18.1.8`. `Some(None)` for an unversioned
/// `libLLVM.so`; `None` for any other file.
fn library_version(file: &str) -> Option<Option<u32>> {
    #[cfg(windows)]
    return windows_library_version(file);
    #[cfg(not(windows))]
    unix_library_version(file)
}

/// The version in the name of a libLLVM file on Linux or macOS.
#[cfg(not(windows))]
fn unix_library_version(file: &str) -> Option<Option<u32>> {
    let rest = file.strip_prefix("libLLVM")?;
    if rest == ".so" || rest == ".dylib" {
        return Some(None);
    }
    // macOS: `libLLVM.19.dylib` or `libLLVM-20.dylib`.
    if let Some(version) = rest
        .strip_prefix('.')
        .or_else(|| rest.strip_prefix('-'))
        .and_then(|r| r.strip_suffix(".dylib"))
    {
        if version.is_empty() || !version.chars().all(|c| c.is_ascii_digit() || c == '.') {
            return None;
        }
        return version.split('.').next()?.parse().ok().map(Some);
    }
    let digits = if let Some(version) = rest.strip_prefix(".so.") {
        version
    } else {
        let version = rest.strip_prefix('-')?;
        &version[..version.find(".so")?]
    };
    if !digits.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    digits.split('.').next()?.parse().ok().map(Some)
}

/// libLLVM files in `dirs`, newest version first and unversioned names
/// last, each real file once.
fn candidates(dirs: &[PathBuf]) -> Vec<String> {
    let mut found: Vec<(u32, PathBuf)> = Vec::new();
    let mut real: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut names: Vec<String> = entries
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            let Some(version) = library_version(&name) else {
                continue;
            };
            if version.is_some_and(|major| major < MIN_LLVM_MAJOR) {
                continue;
            }
            let path = dir.join(&name);
            let Ok(canonical) = std::fs::canonicalize(&path) else {
                continue;
            };
            if real.contains(&canonical) {
                continue;
            }
            let version = version.or_else(|| version_in_path(&canonical));
            real.push(canonical);
            found.push((version.unwrap_or(0), path));
        }
    }
    found.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    found
        .into_iter()
        .map(|(_, path)| path.to_string_lossy().into_owned())
        .collect()
}

fn version_in_path(path: &Path) -> Option<u32> {
    library_version(path.file_name()?.to_str()?).flatten()
}

/// Error diagnostics LLVM reported for one context.
struct Diagnostics {
    api: *const Api,
    errors: Vec<String>,
}

/// Keeps error diagnostics and drops warnings and remarks, as `clang -w`
/// does for hcc's IR.
extern "C" fn on_diagnostic(info: Ref, context: *mut c_void) {
    // SAFETY: `context` is the `Diagnostics` that `compile` registered and
    // keeps alive until the LLVM context is disposed; `info` is valid for
    // the duration of this call.
    unsafe {
        let diagnostics = &mut *context.cast::<Diagnostics>();
        let api = &*diagnostics.api;
        if (api.LLVMGetDiagInfoSeverity)(info) == SEVERITY_ERROR {
            let text = (api.LLVMGetDiagInfoDescription)(info);
            diagnostics.errors.push(api.take_message(text));
        }
    }
}

impl Api {
    /// Copies and frees a message LLVM allocated.
    ///
    /// # Safety
    /// `message` is null or a message from LLVM that `LLVMDisposeMessage` frees.
    unsafe fn take_message(&self, message: *mut c_char) -> String {
        if message.is_null() {
            return "unknown LLVM error".to_string();
        }
        let text = CStr::from_ptr(message).to_string_lossy().trim().to_string();
        (self.LLVMDisposeMessage)(message);
        text
    }
}

/// The LLVM objects of one compilation, freed in reverse order.
struct Session<'a> {
    api: &'a Api,
    context: Ref,
    module: Ref,
    machine: Ref,
    diagnostics: Box<Diagnostics>,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        // SAFETY: each handle was created by this session and is freed once.
        unsafe {
            if !self.machine.is_null() {
                (self.api.LLVMDisposeTargetMachine)(self.machine);
            }
            if !self.module.is_null() {
                (self.api.LLVMDisposeModule)(self.module);
            }
            (self.api.LLVMContextDispose)(self.context);
        }
    }
}

impl Llvm {
    /// An error naming the library when it was built without `arch`.
    pub(crate) fn require(&self, arch: Arch) -> Result<(), String> {
        if self.archs.contains(&arch) {
            Ok(())
        } else {
            Err(format!(
                "libLLVM at {} was built without the {} back end; set HCC_LLVM to one that has it",
                self.path.display(),
                arch.llvm_name()
            ))
        }
    }

    /// Compiles LLVM IR (text or bitcode) named `name` for `triple` into
    /// an object file or assembly.
    pub(crate) fn compile(
        &self,
        ir: &[u8],
        name: &str,
        triple: &str,
        level: Level,
        file_type: FileType,
    ) -> Result<Vec<u8>, String> {
        let api = &self.api;
        let c_name = CString::new(name).unwrap_or_else(|_| c"input".to_owned());
        let c_triple = CString::new(triple).map_err(|_| "invalid target triple".to_string())?;
        let arch = Arch::of_triple(triple)
            .ok_or_else(|| format!("the LLVM library path cannot generate code for {triple}"))?;
        self.require(arch)?;
        // SAFETY: every call below follows the LLVM-C API contract: handles
        // are checked before use, strings are NUL-terminated and outlive the
        // calls, and each allocation is freed exactly once (by `Session` or
        // right after use).
        unsafe {
            let context = (api.LLVMContextCreate)();
            let mut session = Session {
                api,
                context,
                module: std::ptr::null_mut(),
                machine: std::ptr::null_mut(),
                diagnostics: Box::new(Diagnostics {
                    api,
                    errors: Vec::new(),
                }),
            };
            let diagnostics: *mut Diagnostics = &mut *session.diagnostics;
            (api.LLVMContextSetDiagnosticHandler)(context, on_diagnostic, diagnostics.cast());

            let buffer = (api.LLVMCreateMemoryBufferWithMemoryRangeCopy)(
                ir.as_ptr().cast(),
                ir.len(),
                c_name.as_ptr(),
            );
            let mut message = std::ptr::null_mut();
            let mut module = std::ptr::null_mut();
            // LLVMParseIRInContext consumes the buffer.
            if (api.LLVMParseIRInContext)(context, buffer, &mut module, &mut message) != 0 {
                return Err(api.take_message(message));
            }
            session.module = module;

            let mut message = std::ptr::null_mut();
            let broken = (api.LLVMVerifyModule)(module, RETURN_STATUS, &mut message) != 0;
            let verify_text = api.take_message(message);
            if broken {
                return Err(format!("invalid LLVM IR: {verify_text}"));
            }

            let mut target = std::ptr::null_mut();
            let mut message = std::ptr::null_mut();
            if (api.LLVMGetTargetFromTriple)(c_triple.as_ptr(), &mut target, &mut message) != 0 {
                return Err(api.take_message(message));
            }
            let machine = (api.LLVMCreateTargetMachine)(
                target,
                c_triple.as_ptr(),
                arch.cpu().as_ptr(),
                c"".as_ptr(),
                level.codegen(),
                RELOC_PIC,
                CODE_MODEL_DEFAULT,
            );
            if machine.is_null() {
                return Err(format!("LLVM cannot create a target machine for {triple}"));
            }
            session.machine = machine;
            (api.LLVMSetTarget)(module, c_triple.as_ptr());
            let layout = (api.LLVMGetDataLayoutStr)(module);
            if layout.is_null() || *layout == 0 {
                let data = (api.LLVMCreateTargetDataLayout)(machine);
                (api.LLVMSetModuleDataLayout)(module, data);
                (api.LLVMDisposeTargetData)(data);
            }

            for attr_name in level.size_attrs() {
                let kind = (api.LLVMGetEnumAttributeKindForName)(
                    attr_name.as_ptr().cast(),
                    attr_name.len(),
                );
                if kind != 0 {
                    let attr = (api.LLVMCreateEnumAttribute)(context, kind, 0);
                    let optnone_kind = (api.LLVMGetEnumAttributeKindForName)(
                        c"optnone".as_ptr().cast(),
                        c"optnone".to_bytes().len(),
                    );
                    let mut func = (api.LLVMGetFirstFunction)(module);
                    while !func.is_null() {
                        if (api.LLVMIsDeclaration)(func) == 0 {
                            // `optnone` cannot be combined with `optsize` or
                            // `minsize` (LLVM language reference, function
                            // attributes). Leave such functions unchanged.
                            let optnone = optnone_kind != 0
                                && !(api.LLVMGetEnumAttributeAtIndex)(
                                    func,
                                    ATTR_FUNCTION_INDEX,
                                    optnone_kind,
                                )
                                .is_null();
                            if !optnone {
                                (api.LLVMAddAttributeAtIndex)(func, ATTR_FUNCTION_INDEX, attr);
                            }
                        }
                        func = (api.LLVMGetNextFunction)(func);
                    }
                }
            }

            let options = (api.LLVMCreatePassBuilderOptions)();
            let (loops, slp) = level.vectorise();
            (api.LLVMPassBuilderOptionsSetLoopUnrolling)(options, level.unroll().into());
            (api.LLVMPassBuilderOptionsSetLoopVectorization)(options, loops.into());
            (api.LLVMPassBuilderOptionsSetLoopInterleaving)(options, loops.into());
            (api.LLVMPassBuilderOptionsSetSLPVectorization)(options, slp.into());
            let error = (api.LLVMRunPasses)(module, level.pipeline().as_ptr(), machine, options);
            (api.LLVMDisposePassBuilderOptions)(options);
            if !error.is_null() {
                let text = (api.LLVMGetErrorMessage)(error);
                let owned = CStr::from_ptr(text).to_string_lossy().into_owned();
                (api.LLVMDisposeErrorMessage)(text);
                return Err(owned);
            }

            let kind = match file_type {
                FileType::Assembly => 0,
                FileType::Object => 1,
            };
            let mut message = std::ptr::null_mut();
            let mut output = std::ptr::null_mut();
            if (api.LLVMTargetMachineEmitToMemoryBuffer)(
                machine,
                module,
                kind,
                &mut message,
                &mut output,
            ) != 0
            {
                return Err(api.take_message(message));
            }
            let start = (api.LLVMGetBufferStart)(output);
            let size = (api.LLVMGetBufferSize)(output);
            let bytes = if size == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(start.cast::<u8>(), size).to_vec()
            };
            (api.LLVMDisposeMemoryBuffer)(output);
            if !session.diagnostics.errors.is_empty() {
                return Err(session.diagnostics.errors.join("\n"));
            }
            Ok(bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_and_pipelines() {
        assert_eq!(Level::parse("-O"), Some(Level::O1));
        assert_eq!(Level::parse("-Oz"), Some(Level::Oz));
        assert_eq!(Level::parse("-O4"), None);
        assert_eq!(Level::default(), Level::O0);
        assert_eq!(Level::O2.pipeline(), c"default<O2>");
        assert_eq!(Level::Os.pipeline(), c"default<O2>");
        assert_eq!(Level::Oz.pipeline(), c"default<O2>");
        assert_eq!(Level::Os.size_attrs(), &["optsize"]);
        assert_eq!(Level::Oz.size_attrs(), &["optsize", "minsize"]);
        assert!(Level::O2.size_attrs().is_empty());
        assert_eq!(Level::Os.codegen(), Level::O2.codegen());
    }

    #[test]
    fn windows_library_names() {
        for name in ["LLVM-C.dll", "llvm-c.DLL", "LLVM.dll", "libLLVM.dll"] {
            assert_eq!(windows_library_version(name), Some(None), "{name}");
        }
        assert_eq!(windows_library_version("libLLVM-22.dll"), Some(Some(22)));
        for name in [
            "LTO.dll",
            "libclang.dll",
            "libLLVM-.dll",
            "libLLVM-c.dll",
            "LLVM-C.lib",
        ] {
            assert_eq!(windows_library_version(name), None, "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn library_names() {
        assert_eq!(library_version("libLLVM.so.19.1"), Some(Some(19)));
        assert_eq!(library_version("libLLVM.dylib"), Some(None));
        assert_eq!(library_version("libLLVM.19.dylib"), Some(Some(19)));
        assert_eq!(library_version("libLLVM-20.dylib"), Some(Some(20)));
        assert_eq!(library_version("libLLVMSupport.dylib"), None);
        assert_eq!(library_version("libLLVM-18.so"), Some(Some(18)));
        assert_eq!(library_version("libLLVM-18.so.1"), Some(Some(18)));
        assert_eq!(library_version("libLLVM.so"), Some(None));
        assert_eq!(library_version("libLLVM-19-rust-1.85.1-stable.so"), None);
        assert_eq!(library_version("libLLVMSupport.a"), None);
        assert_eq!(library_version("libc.so.6"), None);
    }

    #[cfg(unix)]
    #[test]
    fn newest_library_first() {
        let dir = std::env::temp_dir().join(format!("hcc-llvm-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "libLLVM.so.17",
            "libLLVM.so.18.1",
            "libLLVM.so.20.1",
            "libLLVM.so",
        ] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        let names: Vec<String> = candidates(std::slice::from_ref(&dir))
            .iter()
            .map(|path| {
                Path::new(path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(names, ["libLLVM.so.20.1", "libLLVM.so.18.1", "libLLVM.so"]);
    }

    #[test]
    fn architectures_and_cpus() {
        assert_eq!(Arch::of_triple("x86_64-pc-linux-gnu"), Some(Arch::X86_64));
        assert_eq!(
            Arch::of_triple("aarch64-unknown-linux-gnu"),
            Some(Arch::Aarch64)
        );
        assert_eq!(Arch::of_triple("riscv64-linux-gnu"), None);
        assert_eq!(Arch::X86_64.cpu(), c"x86-64");
        assert_eq!(Arch::Aarch64.cpu(), c"generic");
    }

    #[test]
    fn compiles_a_module_when_installed() {
        if !cfg!(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )) {
            return;
        }
        let Ok(llvm) = llvm() else {
            return;
        };
        assert!(llvm.version.0 >= MIN_LLVM_MAJOR);
        let ir = b"define i32 @f(i32 %x) {\n  %y = add i32 %x, 1\n  ret i32 %y\n}\n";
        for (arch, triple, machine) in [
            (Arch::X86_64, "x86_64-pc-linux-gnu", 62u16),
            (Arch::Aarch64, "aarch64-unknown-linux-gnu", 183u16),
        ] {
            if llvm.require(arch).is_err() {
                continue;
            }
            let object = llvm
                .compile(ir, "f", triple, Level::O2, FileType::Object)
                .unwrap();
            assert_eq!(&object[..4], b"\x7fELF");
            assert_eq!(u16::from_le_bytes([object[18], object[19]]), machine);
            let asm = llvm
                .compile(ir, "f", triple, Level::O0, FileType::Assembly)
                .unwrap();
            assert!(String::from_utf8(asm).unwrap().contains("f:"));
            assert!(llvm
                .compile(b"nonsense", "bad", triple, Level::O0, FileType::Object)
                .is_err());
        }
    }
}
