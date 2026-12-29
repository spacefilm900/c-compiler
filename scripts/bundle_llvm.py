#!/usr/bin/env python3
"""Put the pinned LLVM library into a staged hcc release archive.

    python3 scripts/bundle_llvm.py PLATFORM STAGE [--cache DIR]

PLATFORM is a key of "platforms" in scripts/llvm_bundle.json, which pins
every download by URL and SHA-256. The result is STAGE/lib/llvm, in LLVM's
own layout (lib/ or bin/, and lib/clang/N/lib/...), with the licences in
STAGE/lib/llvm/licenses. hcc finds the library there from STAGE/bin/hcc.

Every shared library in the bundle is then checked: each library it needs
is either in the bundle, found relative to itself, or part of the
operating system. See docs/RELEASING.md for updating the pins.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path, PurePosixPath

MANIFEST = Path(__file__).resolve().with_name("llvm_bundle.json")

# Libraries that every glibc Linux with its developer tools provides.
LINUX_SYSTEM = re.compile(
    r"^(ld-linux-(x86-64|aarch64)\.so\.[12]|libc\.so\.6|libm\.so\.6|libdl\.so\.2|librt\.so\.1|libpthread\.so\.0"
    r"|libstdc\+\+\.so\.6|libgcc_s\.so\.1)$"
)
WINDOWS_SYSTEM = re.compile(r"^(kernel32|advapi32|ntdll|shell32|ole32|user32|ws2_32|psapi)\.dll$")

# The newest symbol versions a Linux release may require, and the newest
# minimum macOS. Together the Linux limits are what Ubuntu 22.04 and
# Debian 12 provide; GLIBCXX_3.4.30 and CXXABI_1.3.13 come with GCC 12.
LINUX_LIMITS = {"GLIBC": "2.35", "GLIBCXX": "3.4.30", "CXXABI": "1.3.13"}
MACOS_LIMIT = "11.0"


class BundleError(Exception):
    pass


def load_manifest(path=MANIFEST):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def sha256_of(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def fetch(url, sha256, cache):
    """The downloaded file, whose checksum must be the pinned one."""
    if not url.startswith("https://") or not re.fullmatch(r"[0-9a-f]{64}", sha256):
        raise BundleError(f"bad pin for {url}")
    cache.mkdir(parents=True, exist_ok=True)
    path = cache / f"{sha256[:16]}-{url.rsplit('/', 1)[1]}"
    if not path.exists():
        print(f"fetching {url}", flush=True)
        partial = path.with_name(path.name + ".part")
        subprocess.run(["curl", "-fsSL", "--retry", "5", "-o", str(partial), url], check=True)
        partial.replace(path)
    actual = sha256_of(path)
    if actual != sha256:
        path.unlink()
        raise BundleError(f"{url}: SHA-256 is {actual}, pinned {sha256}")
    return path


def inside(root, name):
    """ROOT/NAME for a relative NAME that stays inside ROOT."""
    parts = PurePosixPath(name).parts
    if not parts or name.startswith("/") or ".." in parts or "\\" in name or ":" in name:
        raise BundleError(f"unsafe path {name!r}")
    return root.joinpath(*parts)


def copy_stream(source, dest, mode=0o644):
    dest.parent.mkdir(parents=True, exist_ok=True)
    with open(dest, "wb") as out:
        shutil.copyfileobj(source, out, 1 << 20)
    os.chmod(dest, mode)


def extract_zst(archive, wanted, prefix="", licences=None, xz=False):
    """Copy the regular files WANTED ({name in archive: destination}) out of
    a zstd- or xz-compressed tar, and every file under info/licenses/ to
    LICENCES."""
    missing = set(wanted)
    found_licence = False
    unpack = ["xz", "-dcT0"] if xz else ["zstd", "-dcq", "--long=31"]
    with subprocess.Popen([*unpack, str(archive)], stdout=subprocess.PIPE) as proc:
        with tarfile.open(fileobj=proc.stdout, mode="r|") as tar:
            for member in tar:
                name = member.name.removeprefix("./")
                if not name.startswith(prefix):
                    continue
                name = name[len(prefix):]
                if name in missing:
                    if not member.isfile():
                        raise BundleError(f"{name} in {archive.name} is not a regular file")
                    copy_stream(tar.extractfile(member), wanted[name], 0o755 if member.mode & 0o111 else 0o644)
                    missing.discard(name)
                elif licences is not None and member.isfile() and name.startswith("info/licenses/"):
                    copy_stream(tar.extractfile(member), inside(licences, name[len("info/licenses/"):]))
                    found_licence = True
        proc.stdout.read()
    if proc.returncode != 0:
        raise BundleError(f"cannot decompress {archive.name}")
    if missing:
        raise BundleError(f"{archive.name} lacks {', '.join(sorted(missing))}")
    if licences is not None and not found_licence:
        raise BundleError(f"{archive.name} has no licence")


def add_conda(component, archive, root, work):
    wanted = {src: inside(root, dst) for src, dst in component["files"].items()}
    with zipfile.ZipFile(archive) as outer:
        for kind, files, licences in (("pkg-", wanted, None), ("info-", {}, root / "licenses" / component["name"])):
            names = [n for n in outer.namelist() if n.startswith(kind) and n.endswith(".tar.zst")]
            if len(names) != 1:
                raise BundleError(f"{archive.name} is not a conda package")
            inner = work / "inner.tar.zst"
            with outer.open(names[0]) as f:
                copy_stream(f, inner)
            extract_zst(inner, files, licences=licences)


def leading_notice(text):
    """The copyright comment that opens a C file."""
    end = text.find("*/")
    if not text.startswith("/*") or end < 0 or "Copyright" not in text[:end]:
        raise BundleError("expected a copyright notice at the top of the file")
    return text[:end + 2] + "\n"


def add_libxml2(component, archive, root, work, system):
    """libxml2 built without iconv, ICU, zlib and loadable modules, so that
    it needs nothing but the C library."""
    top = f"libxml2-{component['version']}"
    subprocess.run(["tar", "-xf", str(archive), "-C", str(work)], check=True)
    src = work / top
    env = dict(os.environ, CFLAGS="-O2")
    if system == "macos":
        env["MACOSX_DEPLOYMENT_TARGET"] = "11.0"
    log = work / "libxml2.log"
    commands = [
        ["./configure", "--disable-static", "--enable-shared", "--without-iconv", "--without-icu",
         "--without-zlib", "--without-python", "--without-modules"],
        ["make", f"-j{os.cpu_count() or 2}", "libxml2.la"],
    ]
    with open(log, "w") as out:
        for command in commands:
            if subprocess.run(command, cwd=src, env=env, stdout=out, stderr=subprocess.STDOUT).returncode:
                raise BundleError(f"building libxml2 failed:\n{log.read_text(errors='replace')[-4000:]}")
    dest = inside(root, component["dest"])
    built = src / ".libs" / dest.name
    if not built.exists():
        raise BundleError(f"libxml2 did not build {dest.name}")
    with open(built, "rb") as f:
        copy_stream(f, dest, 0o755)
    with open(src / "Copyright", "rb") as f:
        copy_stream(f, root / "licenses" / component["name"] / "Copyright")
    # These two files carry a notice of their own that must be reproduced.
    for name in ("dict.c", "list.c"):
        notice = leading_notice((src / name).read_text(encoding="utf-8"))
        (root / "licenses" / component["name"] / f"{name}.notice").write_text(notice, encoding="utf-8")
    if system == "macos":
        subprocess.run(["install_name_tool", "-id", f"@rpath/{dest.name}", str(dest)], check=True)
        subprocess.run(["codesign", "--force", "--sign", "-", str(dest)], check=True)


def elf_dynamic(data):
    """(dynamic entries, reader of the dynamic string table) of a 64-bit
    little-endian ELF."""
    if data[:6] != b"\x7fELF\x02\x01":
        raise BundleError("not a 64-bit ELF file")
    phoff = struct.unpack_from("<Q", data, 0x20)[0]
    phentsize, phnum = struct.unpack_from("<HH", data, 0x36)
    loads, dynamic = [], None
    for i in range(phnum):
        kind, _, offset, vaddr, _, filesz = struct.unpack_from("<IIQQQQ", data, phoff + i * phentsize)
        if kind == 1:
            loads.append((vaddr, offset, filesz))
        elif kind == 2:
            dynamic = (offset, filesz)
    if dynamic is None:
        raise BundleError("ELF file without a dynamic section")
    entries = []
    for at in range(dynamic[0], dynamic[0] + dynamic[1], 16):
        tag, value = struct.unpack_from("<qQ", data, at)
        if tag == 0:
            break
        entries.append((tag, value))
    strtab = next(v for t, v in entries if t == 5)
    base = next(off + strtab - va for va, off, size in loads if va <= strtab < va + size)

    def text(i):
        return data[base + i:data.index(b"\0", base + i)].decode()

    def offset(address):
        return next(off + address - va for va, off, size in loads if va <= address < va + size)

    return entries, text, offset


def elf_needs(data):
    """(needed libraries, search path entries) of a 64-bit little-endian ELF."""
    entries, text, _ = elf_dynamic(data)
    needed = [text(v) for t, v in entries if t == 1]
    paths = [p for t, v in entries if t in (15, 29) for p in text(v).split(":") if p]
    return needed, paths


def version_key(version):
    return tuple(int(part) for part in version.split("."))


def elf_versions(data):
    """The newest version of each family (GLIBC, GLIBCXX, ...) that an ELF
    file requires, leaving out weak requirements."""
    entries, text, offset = elf_dynamic(data)
    table = dict(entries)
    newest = {}
    if 0x6FFFFFFE not in table:  # DT_VERNEED
        return newest
    at = offset(table[0x6FFFFFFE])
    for _ in range(table.get(0x6FFFFFFF, 0)):
        _, count, _, aux, following = struct.unpack_from("<HHIII", data, at)
        entry = at + aux
        for _ in range(count):
            _, flags, _, name, step = struct.unpack_from("<IHHII", data, entry)
            found = re.fullmatch(r"([A-Z]+)_([0-9]+(?:\.[0-9]+)*)", text(name))
            if found and not flags & 2:  # VER_FLG_WEAK
                family, version = found.groups()
                if family not in newest or version_key(version) > version_key(newest[family]):
                    newest[family] = version
            entry += step
        at += following
    return newest


def macho_minimum(data):
    """The oldest macOS a 64-bit Mach-O file runs on, as "MAJOR.MINOR"."""
    count = struct.unpack_from("<I", data, 16)[0]
    at = 32
    for _ in range(count):
        command, size = struct.unpack_from("<II", data, at)
        if command in (0x32, 0x24):  # LC_BUILD_VERSION, LC_VERSION_MIN_MACOSX
            value = struct.unpack_from("<I", data, at + (12 if command == 0x32 else 8))[0]
            return f"{value >> 16}.{(value >> 8) & 0xFF}"
        at += size
    raise BundleError("Mach-O file without a minimum macOS version")


def check_minimum(files, system):
    """Report what FILES need of the system; fail above the limits."""
    problems = []
    for path in files:
        data = Path(path).read_bytes()
        if system == "linux":
            needs, limits = elf_versions(data), LINUX_LIMITS
        else:
            needs, limits = {"macOS": macho_minimum(data)}, {"macOS": MACOS_LIMIT}
        print(f"{Path(path).name} needs " + ", ".join(f"{k} {v}" for k, v in sorted(needs.items())))
        problems += [f"{Path(path).name} needs {k} {v}, above {limits[k]}" for k, v in needs.items()
                     if k in limits and version_key(v) > version_key(limits[k])]
    if problems:
        raise BundleError("system requirements too new:\n  " + "\n  ".join(problems))


def strip_linux(root):
    """Drop the local symbol tables, which loading the libraries never uses."""
    for lib in sorted(p for p in (root / "lib").iterdir() if p.is_file()):
        subprocess.run(["strip", "--strip-unneeded", str(lib)], check=True)


def macho_needs(data):
    """(needed libraries, search path entries) of a 64-bit Mach-O file."""
    magic, _, _, _, count = struct.unpack_from("<5I", data, 0)
    if magic != 0xFEEDFACF:
        raise BundleError("not a 64-bit Mach-O file")
    needed, paths, at = [], [], 32
    for _ in range(count):
        command, size = struct.unpack_from("<II", data, at)
        if command in (0xC, 0x80000018, 0x8000001F, 0x80000023, 0x20, 0x8000001C):
            offset = struct.unpack_from("<I", data, at + 8)[0]
            name = data[at + offset:at + size].split(b"\0")[0].decode()
            (paths if command == 0x8000001C else needed).append(name)
        at += size
    return needed, paths


def pe_needs(data):
    """The DLLs a PE32+ image imports."""
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise BundleError("not a PE file")
    sections = struct.unpack_from("<H", data, pe + 6)[0]
    optional_size = struct.unpack_from("<H", data, pe + 20)[0]
    optional = pe + 24
    if struct.unpack_from("<H", data, optional)[0] != 0x20B:
        raise BundleError("not a PE32+ file")
    table = [struct.unpack_from("<IIII", data, optional + optional_size + 40 * i + 8) for i in range(sections)]

    def offset(rva):
        for vsize, va, rsize, raw in table:
            if va <= rva < va + max(vsize, rsize):
                return raw + rva - va
        raise BundleError("bad PE address")

    def text(rva):
        at = offset(rva)
        return data[at:data.index(b"\0", at)].decode()

    needed = []
    # The import table and the delay-load table: (directory, entry size, name field).
    for index, size, field in ((1, 20, 12), (13, 32, 4)):
        rva = struct.unpack_from("<I", data, optional + 112 + 8 * index)[0]
        if not rva:
            continue
        at = offset(rva)
        while any(data[at:at + size]):
            needed.append(text(struct.unpack_from("<I", data, at + field)[0]))
            at += size
    return needed


def check_closure(root, system):
    """Fail unless the bundle is self-contained and relocatable."""
    if system == "windows":
        libs = sorted((root / "bin").glob("*.dll"))
    else:
        libs = sorted(p for p in (root / "lib").iterdir() if p.is_file())
    if not libs:
        raise BundleError("the bundle has no libraries")
    present = {p.name.lower() if system == "windows" else p.name for p in libs}
    problems = []
    for lib in libs:
        data = lib.read_bytes()
        if system == "windows":
            problems += [f"{lib.name} needs {n}" for n in pe_needs(data)
                         if n.lower() not in present and not WINDOWS_SYSTEM.match(n.lower())]
            continue
        if system == "linux":
            needed, paths = elf_needs(data)
            local = [n for n in needed if n in present]
            problems += [f"{lib.name} needs {n}" for n in needed if n not in present and not LINUX_SYSTEM.match(n)]
            problems += [f"{lib.name} searches {p}" for p in paths if not p.startswith("$ORIGIN")]
            if local and not any(p.rstrip("/.") == "$ORIGIN" for p in paths):
                problems.append(f"{lib.name} does not search its own directory")
        else:
            needed, paths = macho_needs(data)
            problems += [f"{lib.name} searches {p}" for p in paths if not p.startswith("@loader_path")]
            for n in needed:
                if n.startswith("/usr/lib/") or n.startswith("/System/Library/"):
                    continue
                if not (n.startswith("@rpath/") and n[len("@rpath/"):] in present):
                    problems.append(f"{lib.name} needs {n}")
                elif not any(p.rstrip("/") == "@loader_path" for p in paths):
                    problems.append(f"{lib.name} does not search its own directory")
    if problems:
        raise BundleError("the bundle is not self-contained:\n  " + "\n  ".join(problems))


def add_notices(notices, root, cache):
    for notice in notices:
        with open(fetch(notice["url"], notice["sha256"], cache), "rb") as f:
            copy_stream(f, inside(root / "licenses", notice["dest"]))


def notice_text(manifest, components, system=None):
    lines = [
        f"LLVM {manifest['llvm_version']}, bundled with hcc",
        "",
        "The files under lib/llvm are third-party software. hcc itself is under",
        "the MIT licence in the LICENSE file at the top of this archive. The",
        "components below keep their own licences, whose texts are in",
        "lib/llvm/licenses. hcc loads the LLVM library at run time.",
        "",
    ]
    for c in components:
        how = ("built from this source, without iconv, ICU, zlib or modules"
               if c["kind"] == "libxml2-source" else "files from")
        if system == "linux" and c["kind"] == "conda" and any("/clang/" not in f for f in c["files"]):
            how = "files, with unneeded symbols stripped, from"
        lines += [f"{c['name']} {c['version']} ({c['license']})", f"  {how}: {c['url']}",
                  f"  SHA-256: {c['sha256']}", ""]
    return "\n".join(lines)


def bundle(platform, stage, cache, manifest):
    spec = manifest["platforms"].get(platform)
    if spec is None:
        raise BundleError(f"no LLVM bundle for {platform}")
    root = stage / "lib" / "llvm"
    if root.exists():
        raise BundleError(f"{root} already exists")
    root.mkdir(parents=True)
    for c in spec["components"]:
        archive = fetch(c["url"], c["sha256"], cache)
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp).resolve()
            if c["kind"] == "conda":
                add_conda(c, archive, root, work)
            elif c["kind"] in ("tar.zst", "tar.xz"):
                wanted = {src: inside(root, dst) for src, dst in c["files"].items()}
                extract_zst(archive, wanted, prefix=c["prefix"], xz=c["kind"] == "tar.xz")
            elif c["kind"] == "libxml2-source":
                add_libxml2(c, archive, root, work, spec["os"])
            else:
                raise BundleError(f"unknown kind {c['kind']}")
        add_notices(c.get("notices", []), root, cache)
    add_notices(manifest["notices"], root, cache)
    (root / "NOTICE.txt").write_text(notice_text(manifest, spec["components"], spec["os"]), encoding="utf-8")
    if spec["os"] == "linux":
        strip_linux(root)
    check_closure(root, spec["os"])
    print(f"bundled LLVM {manifest['llvm_version']} for {platform} in {root}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("platform")
    parser.add_argument("stage", type=Path)
    parser.add_argument("--cache", type=Path, default=Path("build/llvm-cache"))
    parser.add_argument("--check-minimum", action="store_true",
                        help="check the system requirements of the binaries in STAGE instead of bundling")
    args = parser.parse_args(argv)
    try:
        manifest = load_manifest()
        if args.check_minimum:
            files = [*sorted((args.stage / "bin").iterdir()),
                     *sorted(p for p in (args.stage / "lib" / "llvm" / "lib").iterdir() if p.is_file())]
            check_minimum(files, manifest["platforms"][args.platform]["os"])
        else:
            bundle(args.platform, args.stage.resolve(), args.cache.resolve(), manifest)
    except (BundleError, subprocess.CalledProcessError) as err:
        print(f"bundle_llvm: {err}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
