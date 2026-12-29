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
cannot load a shared library. They are built on Ubuntu 24.04.

Before the smoke test the workflow removes the runner's own LLVM. It then
unpacks the archive in another directory and runs
`scripts/release_smoke.sh`, which compiles and links through the bundled
library with no Clang available.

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
  system.
- Windows uses the self-contained `LLVM-C.dll` and compiler-rt from the
  official LLVM release. The platform's linker (`link.exe`) is used, so
  LLD is not bundled.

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
4. If the new libLLVM needs another library, add it as a component with
   its licence. `bundle_llvm.py` fails and names any that is missing.
   Prefer permissively licensed dependencies.
5. Open a pull request. Changing the pins starts the release dry run on
   all four platforms. Check that it passes and note the archive sizes in
   the job summaries.

To try one platform locally: `python3 scripts/bundle_llvm.py linux-x86_64 STAGE`.
This needs `curl`. Linux and macOS bundles also need `zstd`, `xz`, a C
compiler, `make` and `pkg-config`; the Windows bundle needs `xz`. After a
failed attempt, remove `STAGE/lib/llvm` before trying again.
