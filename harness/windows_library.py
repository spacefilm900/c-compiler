"""The large-program harnesses on Windows x64 (PLAN.md step 21).

When HCC_WINDOWS_TARGET names a Windows x64 target and a harness runs with
`--backend llvm-library`, `llvm_library.isolate` sets up this adapter:

- The harness keeps starting `CLANG` and its isolated compiler by name.
  This module rewrites those two commands as they are started: hcc's gets
  the target and an environment whose PATH is an
  empty directory, with the linker named by HCC_LD; Clang's gets the same
  target.
- Executables are linked with a `.exe` suffix, and starting one of the
  harness's executables starts that file, under Wine on a Linux host.

Rewriting commands in one place keeps the harnesses' own Windows-specific
code to their compile and link flags. Nothing here is active unless
HCC_WINDOWS_TARGET is set.

Env: HCC_WINDOWS_TARGET (x86_64-w64-windows-gnu or x86_64-pc-windows-msvc);
for MinGW-w64 on Windows, MINGW_SYSROOT or MINGW_GCC as in windows_x64.py;
HCC_WINDOWS_LD, when set, is the linker for hcc's builds.
"""

from __future__ import annotations

import atexit
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import windows_x64  # noqa: E402

GNU, MSVC = windows_x64.GNU, windows_x64.MSVC
TARGET = os.environ.get("HCC_WINDOWS_TARGET", "")
if TARGET and TARGET not in (GNU, MSVC):
    raise SystemExit(f"HCC_WINDOWS_TARGET must be {GNU} or {MSVC}, not {TARGET}")
ACTIVE = bool(TARGET)
IS_MSVC = TARGET == MSVC


def llvm_dll(clang: str) -> str | None:
    """The LLVM library beside `clang` on Windows, else on PATH."""
    dirs = []
    found = shutil.which(clang)
    if found:
        dirs.append(os.path.dirname(os.path.realpath(found)))
    dirs += [d for d in os.environ.get("PATH", "").split(os.pathsep) if d]
    for d in dirs:
        try:
            names = os.listdir(d)
        except OSError:
            continue
        for name in sorted(names, reverse=True):
            if name.lower() == "llvm-c.dll" or re.fullmatch(r"libllvm-\d+\.dll", name.lower()):
                return os.path.join(d, name)
    return None


def linker(target: str, library: str) -> str:
    """The linker hcc is to use for `target`."""
    chosen = os.environ.get("HCC_WINDOWS_LD")
    if chosen:
        return os.path.abspath(shutil.which(chosen) or chosen)
    beside = os.path.dirname(library)
    names = ["lld-link"] if target == MSVC else ["x86_64-w64-mingw32-ld", "ld.lld"]
    if target == MSVC and windows_x64.NATIVE:
        for d in os.environ.get("PATH", "").split(os.pathsep):
            if d and os.path.isfile(os.path.join(d, "link.exe")) and os.path.isfile(os.path.join(d, "cl.exe")):
                return os.path.join(d, "link.exe")
    if target == GNU and windows_x64.NATIVE:
        gcc = shutil.which(windows_x64.MINGW_GCC)
        if gcc and os.path.isfile(os.path.join(os.path.dirname(gcc), "ld.exe")):
            return os.path.join(os.path.dirname(gcc), "ld.exe")
        names = names[1:]
    for name in names:
        found = shutil.which(name) or shutil.which(name, path=beside)
        if found:
            return os.path.abspath(found)
    raise SystemExit(f"no linker for {target} ({' or '.join(names)}); set HCC_WINDOWS_LD")


def toolchain_flags(target: str, native: bool = windows_x64.NATIVE) -> tuple[list[str], list[str]]:
    """(hcc's flags, Clang's flags) that select `target` and its headers."""
    ours = ["-target", target]
    theirs = ["-target", target]
    if native and target == GNU:
        root = windows_x64.mingw_sysroot()
        if not root:
            raise SystemExit("MinGW-w64 not found (MINGW_GCC, MINGW_SYSROOT)")
        ours += ["-isysroot", root]
        theirs += [f"--sysroot={root}"]
    elif not native and target == MSVC:
        raise SystemExit(f"{MSVC} builds of the large programs need a Windows host")
    return ours, theirs


def compiler_env(empty_dir: str, library: str, ld: str) -> dict[str, str]:
    """hcc's environment: nothing on PATH, the library and linker named."""
    env = {k: v for k, v in os.environ.items() if k.upper() not in ("HCC_CLANG", "HCC_LD", "HCC_AS", "PATH")}
    env.update(PATH=empty_dir, HCC_LLVM=library, HCC_LD=ld)
    return env


def exe_name(path: str) -> str:
    return path if path.lower().endswith(".exe") else path + ".exe"


class Adapter:
    def __init__(self, handle: str, compiler: str, ours: list[str], env: dict, clang: str, theirs: list[str],
                 link_reference: str | None = None, runner: list[str] | None = None):
        self.handle, self.compiler, self.ours, self.env = handle, compiler, ours, env
        self.clang, self.theirs = clang, theirs
        self.link_reference, self.runner = link_reference, runner or []
        self.built: set[str] = set()

    @staticmethod
    def key(path: str) -> str:
        return os.path.normcase(os.path.abspath(path))

    def executable(self, args: list[str]) -> list[str]:
        """`args` of a link command, with the output renamed to end in .exe."""
        if "-c" in args or "-shared" in args or "-o" not in args:
            return args
        at = args.index("-o") + 1
        self.built.add(self.key(args[at]))
        return [*args[:at], exe_name(args[at]), *args[at + 1:]]

    def msvc_link(self, args: list[str]) -> list[str]:
        """What both MSVC links of an executable get: the 8 MiB stack that
        Linux gives by default. link.exe's 1 MiB is too small for Lua's
        tests in an unoptimised build."""
        if self.theirs[1:2] != [MSVC] or "-c" in args or "-shared" in args or "-o" not in args:
            return []
        return ["-Wl,/STACK:8388608"]

    def rewrite(self, cmd: list, env: dict | None) -> tuple[list, dict | None]:
        cmd = [os.fspath(c) if not isinstance(c, str) else c for c in cmd]
        head, args = cmd[0], cmd[1:]
        if head == self.handle:
            return [self.compiler, *self.ours, *self.executable([*args, *self.msvc_link(args)])], dict(self.env)
        if head == self.clang:
            if args[:1] in (["--version"], ["-dumpmachine"]):
                return cmd, env
            if self.link_reference and "-c" not in args:
                return [self.link_reference, *self.executable(args)], env
            if self.theirs[1:2] == [MSVC] and "-c" not in args:
                args = [*args, *self.msvc_link(args), "-llegacy_stdio_definitions"]
            return [self.clang, *self.theirs, *self.executable(args)], env
        if self.key(head) in self.built:
            if self.runner:
                env = dict(env if env is not None else os.environ)
                for k, v in windows_x64.wine_env().items():
                    if k.startswith("WINE"):
                        env.setdefault(k, v)
            return [*self.runner, exe_name(head), *args], env
        return cmd, env


ADAPTER: Adapter | None = None


def install(compiler: Path, clang: str) -> Path:
    """Route this process's child processes through an Adapter and return
    the name the harness uses for hcc."""
    global ADAPTER
    if ADAPTER is not None:
        return Path(ADAPTER.handle)
    library = os.environ.get("HCC_LLVM") or (llvm_dll(clang) if windows_x64.NATIVE else "")
    if not library:
        raise SystemExit("no LLVM-C.dll found; install LLVM or set HCC_LLVM to its path")
    library = os.path.abspath(library)
    ours, theirs = toolchain_flags(TARGET)
    ld = linker(TARGET, library)
    work = tempfile.mkdtemp(prefix="hcc-llvm-library-")
    atexit.register(shutil.rmtree, work, True)
    empty = os.path.join(work, "empty")
    os.mkdir(empty)
    # As in windows_x64.py: MinGW-w64's own gcc links the reference.
    reference, runner = (windows_x64.MINGW_GCC if TARGET == GNU else None), None
    if not windows_x64.NATIVE:
        missing = windows_x64.available(TARGET)
        if missing:
            raise SystemExit(missing)
        runner = [windows_x64.WINE]
        windows_x64.start_server()
    adapter = Adapter(os.path.join(work, "hcc"), os.path.abspath(compiler), ours,
                      compiler_env(empty, library, ld), clang, theirs, reference, runner)
    base = subprocess.Popen

    class Routed(base):  # type: ignore[misc, valid-type]
        def __init__(self, args, *rest, **kwargs):
            if isinstance(args, (list, tuple)) and args and not rest:
                args, kwargs["env"] = adapter.rewrite(list(args), kwargs.get("env"))
            super().__init__(args, *rest, **kwargs)

    subprocess.Popen = Routed
    ADAPTER = adapter
    print(f"LLVM library: {library} (target {TARGET}; hcc's PATH is empty; linker {ld})", flush=True)
    return Path(adapter.handle)


def run_plain(cmd: list[str], timeout: float, cwd=None) -> dict:
    """run_sqlite.run_wait4's result where os.fork and wait4 are missing.
    Peak memory is not measured, so max_rss_kb is None."""
    start = time.perf_counter()
    try:
        proc = subprocess.run(cmd, capture_output=True, stdin=subprocess.DEVNULL, timeout=timeout,
                              check=False, cwd=cwd)
        rc, out, err, late = proc.returncode, proc.stdout, proc.stderr, False
    except subprocess.TimeoutExpired as exc:
        rc, out, err, late = 124, exc.stdout or b"", (exc.stderr or b"") + f"timed out after {timeout}s\n".encode(), True
    # link.exe reports its errors on standard output.
    if rc and ADAPTER is not None and cmd[0] in (ADAPTER.handle, ADAPTER.clang):
        err = err + out
    return {"rc": rc, "seconds": time.perf_counter() - start, "timed_out": late, "max_rss_kb": None,
            "stdout": out, "stderr": err}


def exit_status(rc: int) -> int:
    """DOOM ends a demo with exit(-1), which is 255 on Unix and Wine and
    4294967295 on Windows."""
    return rc & 0xFF if ACTIVE and rc > 255 else rc
