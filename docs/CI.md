# Automatic checks

Every change proposed for hcc is checked automatically on GitHub, and more checks run after a change is accepted, every night and every week. This page lists those checks, for people working on hcc. Each check is set up by a workflow: a file in `.github/workflows/` that tells GitHub what to build and test, and when. The README's "Automatic checks" section gives a shorter summary.

Every action is pinned to a commit: `actions/checkout` v7.0.1,
`dtolnay/rust-toolchain` v1 (Rust 1.85.1), `actions/cache` v6.1.0,
`actions/upload-artifact` v7.0.2 and `actions/download-artifact` v8.0.2.
Job tokens have read-only access to the repository contents.

- `ci.yml`, on pull requests and pushes to `main` (not for documentation
  only): formatting, clippy, unit tests, the differential harness, dump
  tests and the arm64 and Intel macOS checks under qemu (25 minutes at
  most), plus one job each for the Windows stand-in under Wine, the
  Writing a C Compiler suite, Csmith, One True AWK, GCC torture,
  performance, DOOM, Lua, QuickJS, SQLite and zlib. Another job builds the eight open source projects with their own build systems and checks that their own tests give the same results as when built with Clang. The large-program jobs
  build through the LLVM library, and two jobs test the bundled LLVM on
  Linux x86-64 and arm64.
- `linux-arm64.yml`: a quick native arm64 job on pull requests, and the
  full suites nightly after `main` changes.
- `macos.yml` after merges to `main` and by hand; `windows.yml` by hand;
  `weekly-platforms.yml` every week ([docs/WEEKLY_PLATFORMS.md](WEEKLY_PLATFORMS.md));
  `fuzz.yml` by hand ([docs/FUZZING.md](FUZZING.md)).
- `step21-macos.yml` and `step21-windows.yml` check the LLVM library path
  on `main`: a quick check on most pull requests, the full suite
  after merges and for changes to that path.
- On `main`, `ci.yml` also tests hcc's own native back-end at `-O0`, `-O1` and `-O2`, and `own-backend-nightly.yml` runs longer tests at `-O0` and `-O1`.
- `release.yml` builds the release archives on a version tag
  ([docs/RELEASING.md](RELEASING.md)).
