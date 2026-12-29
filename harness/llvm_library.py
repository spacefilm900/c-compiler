"""Support for `--backend llvm-library` in the large-program harnesses,
and the libLLVM lookup `run_tests.py` shares with them.

With that option (PLAN.md step 21, docs/LLVM_LIBRARY.md) hcc writes each
object itself through the LLVM library (`hcc -c`) and links the programs
itself (`hcc --llvm-driver=library --link`). hcc runs with a PATH that
holds only the linker and the assembler, so Clang cannot take part in
hcc's builds. Clang still builds the reference programs.
"""

from __future__ import annotations

import atexit
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from target_arch import arch_of, clang_triple  # noqa: E402
import windows_library  # noqa: E402

# Set by HCC_WINDOWS_TARGET: the harnesses build for that Windows x64
# target (see windows_library.py).
WINDOWS = windows_library.ACTIVE
WINDOWS_MSVC = windows_library.IS_MSVC

BACKEND = "llvm-library"
HELP = "llvm-library: hcc writes and links its objects itself through the LLVM library, without Clang"
SCORECARD = "hcc through the LLVM library (`hcc -c` and `hcc --llvm-driver=library --link`)"


def object_flags(opt: str) -> list[str]:
    """The flags that make hcc write an object at `opt`."""
    return [f"-{opt}", "-c"]


def link_driver(compiler: Path) -> list[str]:
    """The command that links hcc's objects into a program."""
    return [str(compiler), "--llvm-driver=library", "--link"]


def library_for(major: int) -> str | None:
    """The libLLVM of LLVM release `major`, or None.

    LLVM releases differ in where an argument after a stacked __int128 goes
    (LLVM 20 moved it to %r9, as GCC has it), so both sides of a comparison
    must use the same LLVM release.
    """
    if sys.platform == "darwin":
        return macos_library()
    dirs = [d for d in os.environ.get("LD_LIBRARY_PATH", "").split(":") if d]
    multiarch = f"{os.uname().machine}-linux-gnu"
    dirs += [f"/usr/lib/{multiarch}", f"/lib/{multiarch}", "/usr/local/lib", "/usr/local/lib64",
             "/usr/lib64", "/usr/lib", f"/usr/lib/llvm-{major}/lib", f"/usr/lib64/llvm{major}/lib64",
             f"/usr/lib/llvm{major}/lib", f"/opt/llvm-{major}/lib"]
    pattern = re.compile(rf"libLLVM(\.so\.{major}(\.[0-9]+)*|-{major}(\.[0-9]+)*\.so(\.[0-9]+)*)$")
    for d in dirs:
        try:
            names = sorted(os.listdir(d))
        except OSError:
            continue
        for name in names:
            if pattern.match(name) and os.path.isfile(os.path.join(d, name)):
                return os.path.join(d, name)
    return None


def macos_library() -> str | None:
    """A libLLVM on macOS, or None.

    Apple's Clang is numbered differently from LLVM, and Homebrew's
    `libLLVM.dylib` carries no version in its name, so the release cannot be
    matched by name. The first library found is used, in hcc's own search
    order: Homebrew's `llvm`, then its versioned `llvm@N` formulas, newest
    first, in the Apple Silicon and Intel prefixes.
    """
    dirs = [d for var in ("DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH")
            for d in os.environ.get(var, "").split(":") if d]
    for prefix in ("/opt/homebrew", "/usr/local"):
        dirs.append(f"{prefix}/opt/llvm/lib")
        dirs += [f"{prefix}/opt/llvm@{major}/lib" for major in range(40, 17, -1)]
        dirs.append(f"{prefix}/lib")
    for d in dirs:
        for name in ("libLLVM.dylib",):
            if os.path.isfile(os.path.join(d, name)):
                return os.path.join(d, name)
    return None


def tool_names(host: str, target: str) -> list[str]:
    """The linker and assembler hcc looks for when building for `target`."""
    prefix = "" if host == target else f"{target}-linux-gnu-"
    return [prefix + "ld", prefix + "as"]


def isolate(compiler: Path, clang: str) -> Path:
    """A wrapper that runs `compiler` with only the linker and assembler on
    its PATH. Unless HCC_LLVM is set, it uses the libLLVM of `clang`'s
    release, so both builds use the same LLVM. When `clang` targets the
    other Linux architecture, the wrapper builds for that target too.
    Exits when the library or either tool is missing."""
    if WINDOWS:
        if not windows_library.windows_x64.NATIVE and not os.environ.get("HCC_LLVM"):
            version = subprocess.run([clang, "--version"], capture_output=True, text=True, timeout=30,
                                     check=False).stdout
            release = re.search(r"version (\d+)", version)
            library = library_for(int(release.group(1))) if release else None
            if library is None:
                raise SystemExit("no libLLVM found for the oracle Clang's release; set HCC_LLVM to its path")
            os.environ["HCC_LLVM"] = library
        return windows_library.install(compiler, clang)
    if os.name == "nt":
        raise SystemExit(f"on Windows, set HCC_WINDOWS_TARGET to {windows_library.GNU} or {windows_library.MSVC}")
    host = arch_of(os.uname().machine)
    triple = clang_triple(clang)
    target = arch_of(triple) or host
    supported = ("x86_64", "aarch64")
    linux = (sys.platform.startswith("linux") and host in supported and target in supported
             and not (triple and "linux" not in triple))
    # On macOS the oracle is Apple's Clang, whose triple is arm64-apple-darwin
    # or x86_64-apple-darwin; hcc builds for the host, as the oracle does.
    macos = sys.platform == "darwin" and host in supported and (not triple or "apple" in triple)
    if not (linux or macos):
        raise SystemExit(f"--backend {BACKEND} supports only x86-64 and AArch64 Linux and macOS, "
                         f"not {triple or host} on {sys.platform} {host}")
    env = dict(os.environ)
    if not env.get("HCC_LLVM"):
        try:
            version = subprocess.run([clang, "--version"], capture_output=True, text=True,
                                     timeout=30, check=False).stdout
        except (OSError, subprocess.TimeoutExpired):
            version = ""
        found = re.search(r"version (\d+)", version)
        if not found and not macos:
            raise SystemExit(f"cannot read the LLVM release from `{clang} --version`")
        library = library_for(int(found.group(1)) if found else 0)
        if library is None and macos:
            raise SystemExit("no libLLVM.dylib found; install Homebrew's llvm (brew install llvm) "
                             "or set HCC_LLVM to its path")
        if library is None:
            raise SystemExit(f"no libLLVM {found.group(1)} found for the oracle Clang's release; "
                             "install it or set HCC_LLVM to its path")
        env["HCC_LLVM"] = library
    work = Path(tempfile.mkdtemp(prefix="hcc-llvm-library-"))
    atexit.register(shutil.rmtree, work, True)
    bin_dir = work / "bin"
    bin_dir.mkdir()
    for name in tool_names(host, target):
        path = shutil.which(name)
        if path is None:
            raise SystemExit(f"--backend {BACKEND} needs {name} on PATH")
        (bin_dir / name).symlink_to(os.path.abspath(path))
    settings = [f"PATH={shlex.quote(str(bin_dir))}", f"HCC_LLVM={shlex.quote(os.path.abspath(env['HCC_LLVM']))}"]
    cross = "" if target == host else f" -target {target}-linux-gnu"
    wrapper = work / "hcc"
    wrapper.write_text(
        "#!/bin/sh\n"
        "unset HCC_CLANG HCC_LD HCC_AS\n"
        f"{' '.join(settings)} exec {shlex.quote(os.path.abspath(compiler))}{cross} \"$@\"\n"
    )
    wrapper.chmod(0o755)
    print(f"LLVM library: {env['HCC_LLVM']} (hcc's PATH holds only {', '.join(tool_names(host, target))})",
          flush=True)
    return wrapper
