# Releasing hcc

Each step needs the owner's approval; nothing here runs on its own.

1. Make sure `main` is green and that `Cargo.toml`, `CHANGELOG.md` and
   `docs/release-notes/vX.Y.Z.md` all name the new version.
2. Tag the merge commit and push the tag:

   ```sh
   git tag -a vX.Y.Z -m "hcc X.Y.Z" <commit>
   git push origin vX.Y.Z
   ```

3. The `release` workflow (`.github/workflows/release.yml`) builds and
   smoke-tests the four archives. It checks that the tag matches
   `Cargo.toml` and uploads one `release-bundle` artifact: the archives and
   `SHA256SUMS`. The workflow has read-only repository access and does not
   create the release.
4. Download the bundle, check it, and create the release from it:

   ```sh
   gh run download <run-id> --name release-bundle --dir dist
   (cd dist && sha256sum -c SHA256SUMS)
   gh release create vX.Y.Z --verify-tag --draft --title "hcc X.Y.Z" \
     --notes-file docs/release-notes/vX.Y.Z.md dist/*.tar.gz dist/*.zip dist/SHA256SUMS
   ```

5. Read the draft on GitHub, then publish it.

## What the archives contain

Each archive holds `bin/hcc`, hcc's headers in `include/`, `lib/threads.c`,
the user documentation and a bundled LLVM library in `lib/llvm`. The
layout inside `lib/llvm` is LLVM's own: the library in `lib/` (Linux,
macOS) or `bin/` (Windows), compiler-rt under `lib/clang/N/lib/`, the
licences in `licenses/` and a list of components in `NOTICE.txt`. hcc
itself stays under the MIT licence.

The Linux binaries link against glibc, because a static musl binary
cannot load a shared library. hcc and the bundled libxml2 are built in an
Ubuntu 22.04 container (`scripts/release-linux-container.sh`).

| Archive | Minimum system |
| --- | --- |
| Linux x86-64 and arm64 | glibc 2.35 and the libstdc++ of GCC 12 (`GLIBCXX_3.4.30`): Ubuntu 22.04, Debian 12, RHEL 10 or later |
| macOS arm64 | macOS 11 |
| Windows x64 | Windows 10 |

`bundle_llvm.py --check-minimum` fails the build if a Linux or macOS
binary needs more. The Windows `hcc.exe` links the C runtime statically.

Before the smoke test the workflow removes the runner's own LLVM. It then
unpacks the archive in another directory and runs
`scripts/release_smoke.sh`, which compiles and links through the bundled
library with no Clang available. On Linux the test runs again in the
Ubuntu 22.04 container. On Windows it covers both MSVC and MinGW-w64.

## The bundled LLVM library

`scripts/llvm_bundle.json` pins the LLVM version and every download by
URL and SHA-256. `scripts/bundle_llvm.py PLATFORM STAGE` fetches them,
refuses any checksum mismatch, and checks that every library the bundle
needs is in the bundle, found relative to it, or part of the operating
system.

- Linux and macOS use conda-forge's prebuilt `libllvm`, `compiler-rt`,
  zlib, zstd and, on macOS, libc++. The official LLVM releases for these
  platforms ship no shared libLLVM. libxml2, which that libLLVM needs, is
  built from its pinned source without iconv, so no copyleft library is
  bundled. On Linux, glibc, `libstdc++` and `libgcc_s` come from the
  system, and unneeded symbols are stripped from the shared libraries.
- Windows uses the self-contained `LLVM-C.dll` and compiler-rt from the
  official LLVM release. The platform's linker (`link.exe` or MinGW-w64's
  `ld`) is used, so LLD is not bundled.

Besides each component's own licence, `lib/llvm/licenses` holds LLVM's
third-party notices (the regex and BLAKE3 code), the credits that the
compiler-rt and libc++ licences refer to, and the separate notices of
libxml2's `dict.c` and `list.c`.

### Why LLVM 22

LLVM 20 and later pass an argument after a stacked `__int128` as the
System V ABI and GCC do, which LLVM 18 and 19, used by the older CI jobs,
do not (see [LLVM_LIBRARY.md](LLVM_LIBRARY.md)). 22.1.8 is the last
release of its series, and LLVM 23 is ruled out below. Older conda-forge
builds need no older system.

### Testing the bundled version

CI tests the pinned library itself, so changing the pins moves these
checks with them:

- The `bundled-llvm` jobs of `ci.yml` run the core harness at `-O0`,
  `-O1` and `-O2` on Linux x86-64 and arm64, against the Clang of the same
  major release.
- `step21-macos.yml` uses it on Apple Silicon and `step21-windows.yml` for
  MSVC and MinGW-w64: the core harness and the large programs at all three
  levels in the full suite.

The six large programs on Linux x86-64 were run once with the bundled
LLVM 22.1.8, on 2026-12-29: Lua, SQLite, QuickJS, DOOM, zlib and One True
AWK at `-O0`, `-O1` and `-O2`, with test262 at `-O2`. All matched Clang
22.1.8. A closing run on 2026-12-30 added these programs natively on
Linux arm64 and test262 on macOS;
[LLVM_LIBRARY.md](LLVM_LIBRARY.md#results-across-platforms) has the
results. The x86-64 programs stay out of regular CI with the bundled
library because the same jobs already run them through the runner's LLVM.

### Updating the pinned version

1. Choose an LLVM release that both conda-forge and the official Windows
   release provide, and whose `-S` output the system assembler accepts.
   LLVM 23 writes the `.prefalign` directive, which GNU `as` 2.42 to 2.44
   reject, so 22.1.8 is pinned.
2. In `scripts/llvm_bundle.json`, set `llvm_version` and replace each
   component's `version`, `url`, `sha256` and file names. Conda-forge
   packages are listed at
   `https://api.anaconda.org/package/conda-forge/libllvmNN/files` (and
   likewise for `compiler-rtNN_linux-64`, `compiler-rtNN_linux-aarch64`,
   `compiler-rtNN_osx-arm64`, `libzlib`, `zstd` and `libcxx`); check that
   the dependency versions satisfy the new `libllvm` package. Take the
   official release's checksum from the `digest` field of its GitHub
   release assets.
3. Point the licence URLs at the new `llvmorg-X.Y.Z` tag and update their
   checksums. Check that the new release has no further licence files.
   The `bundled-llvm` jobs need `clang-NN` on their Ubuntu release.
4. If the new libLLVM needs another library, add it as a component with
   its licence. `bundle_llvm.py` fails and names any that is missing.
   Prefer permissively licensed dependencies.
5. Open a pull request. Changing the pins starts the release dry run on
   all four platforms. Check that it passes and note the archive sizes in
   the job summaries.

To try one platform locally: `python3 scripts/bundle_llvm.py linux-x86_64 STAGE`.
This needs `curl`. Linux and macOS bundles also need `zstd`, `xz`, a C
compiler, `make` and `pkg-config`, and Linux also `strip`; the Windows
bundle needs `xz`. After a
failed attempt, remove `STAGE/lib/llvm` before trying again.
