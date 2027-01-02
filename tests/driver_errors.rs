//! End-to-end tests for command-line and file error messages.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "hcc-driver-errors-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("dir")).unwrap();
        fs::write(path.join("a.c"), "int main(void) { return 0; }\n").unwrap();
        Self(path)
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_hcc"))
            .args(args)
            .current_dir(&self.0)
            .output()
            .unwrap()
    }

    fn option_error(&self, args: &[&str], message: &str) {
        let out = self.run(args);
        let err = String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n");
        assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
        assert_eq!(
            err,
            format!("hcc: error: {message}\nRun 'hcc --help' for the options.\n"),
            "{args:?}"
        );
    }

    fn file_error(&self, args: &[&str], path: &str, cause: std::io::Error) {
        let out = self.run(args);
        let err = String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n");
        let text = cause.to_string();
        let reason = match text.rfind(" (os error ") {
            Some(start) => &text[..start],
            None => &text,
        };
        assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
        assert_eq!(err, format!("{path}: error: {reason}\n"), "{args:?}");
        assert!(!err.contains("os error"), "{err}");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn invalid_language_standard_lists_the_standards() {
    let dir = TempDir::new();
    for option in ["-std=c23", "-Wp,-std=c23"] {
        dir.option_error(
            &[option, "a.c"],
            "-std=c23: the value must be c89, c99, c11, c17, gnu89, gnu99, gnu11 or gnu17 (other common names for these, such as c18 and c90, also work)",
        );
    }
    // Older spellings that the message does not list remain accepted.
    for standard in [
        "c89", "c99", "c11", "c17", "gnu89", "gnu99", "gnu11", "gnu17", "c18", "gnu18",
    ] {
        let option = format!("-std={standard}");
        let out = dir.run(&["--dump-ir", &option, "a.c"]);
        assert!(
            out.status.success(),
            "{standard}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn invalid_target_lists_the_targets() {
    let dir = TempDir::new();
    let message = "--target=sparc: the target must be x86_64-linux-gnu, aarch64-linux-gnu, arm64-apple-macos, x86_64-apple-macos, x86_64-w64-windows-gnu (Windows with MinGW-w64) or x86_64-pc-windows-msvc (Windows with Visual Studio). A Mac target can end in a macOS version, such as arm64-apple-macos14.";
    dir.option_error(&["--target=sparc", "a.c"], message);
    dir.option_error(&["-target", "sparc", "a.c"], message);
}

#[test]
fn mac_options_are_rejected_for_other_targets() {
    let dir = TempDir::new();
    dir.option_error(
        &["--target=x86_64-linux-gnu", "-arch", "x86_64", "a.c"],
        "-arch works only when building for a Mac",
    );
    dir.option_error(
        &["--target=x86_64-linux-gnu", "-dynamiclib", "a.c"],
        "-dynamiclib works only when building for a Mac",
    );
    for flag in [
        "-install_name",
        "-compatibility_version",
        "-current_version",
    ] {
        dir.option_error(
            &["--target=x86_64-linux-gnu", flag, "1", "a.c"],
            &format!("{flag} works only when building for a Mac"),
        );
    }
}

#[test]
fn invalid_input_language_lists_the_languages() {
    TempDir::new().option_error(
        &["-x", "c++", "a.c"],
        "-x c++: the language must be c, cpp-output, assembler, assembler-with-cpp or none",
    );
}

#[test]
fn invalid_preprocessor_option_lists_the_options() {
    TempDir::new().option_error(
        &["-Wp,-M", "a.c"],
        "-Wp,-M: after -Wp, the options must be -D, -U, -I, -std=, -P, -dM or -trigraphs",
    );
}

#[test]
fn file_errors_show_the_system_reason_without_an_error_number() {
    let dir = TempDir::new();
    let missing = || fs::read(dir.0.join("nosuch.c")).unwrap_err();
    let missing_output = || fs::write(dir.0.join("nodir/out"), "").unwrap_err();

    dir.file_error(&["--dump-ir", "nosuch.c"], "nosuch.c", missing());
    dir.file_error(
        &["--dump-ir", "a.c", "-o", "nodir/out"],
        "nodir/out",
        missing_output(),
    );
    dir.file_error(
        &["-c", "a.c", "-o", "nodir/out"],
        "nodir/out",
        missing_output(),
    );
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    dir.file_error(
        &["-S", "a.c", "-o", "nodir/out", "--backend=hcc"],
        "nodir/out",
        missing_output(),
    );

    let out = dir.run(&["--dump-ir", "dir"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.starts_with("dir: error: "), "{err}");
    assert!(!err.contains("os error"), "{err}");

    let out = dir.run(&["@dir", "a.c"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(err.contains("cannot read response file 'dir': "), "{err}");
    assert!(!err.contains("os error"), "{err}");
}

#[cfg(unix)]
#[test]
fn permission_errors_omit_the_error_number() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    let output = dir.0.join("readonly");
    fs::write(&output, "").unwrap();
    fs::set_permissions(&output, fs::Permissions::from_mode(0o444)).unwrap();
    match fs::write(&output, "") {
        Err(cause) => dir.file_error(&["--dump-ir", "a.c", "-o", "readonly"], "readonly", cause),
        // Running as root bypasses write permissions.
        Ok(()) => {}
    }
    fs::set_permissions(&output, fs::Permissions::from_mode(0o644)).unwrap();
}

fn check_compatibility_warning_forms(name: &str) {
    let dir = TempDir::new();
    for prefix in ["-W", "-Wno-", "-Werror=", "-Wno-error="] {
        let option = format!("{prefix}{name}");
        let out = dir.run(&[&option, "--dump-ir", "a.c", "-o", "a.ll"]);
        assert!(
            out.status.success(),
            "{option}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.stderr.is_empty(), "{option}: {:?}", out.stderr);
    }
}

#[test]
fn accepts_unknown_warning_option_flags() {
    check_compatibility_warning_forms("unknown-warning-option");
}

#[test]
fn accepts_unused_command_line_argument_flags() {
    check_compatibility_warning_forms("unused-command-line-argument");
}

#[test]
fn rejects_unrecognized_warning_names_alongside_recognized_ones() {
    let dir = TempDir::new();
    for option in [
        "-Wnot-a-real-warning",
        "-Werror=not-a-real-warning",
        "-Wunknown-warning-option-extra",
        "-Werror=unused-command-line-argument-extra",
    ] {
        dir.option_error(
            &[
                "-Werror=unknown-warning-option",
                "-Werror=unused-command-line-argument",
                option,
                "--dump-ir",
                "a.c",
                "-o",
                "a.ll",
            ],
            &format!("unknown warning option '{option}'"),
        );
    }
    // As before, disabling an unrecognized warning is accepted.
    let out = dir.run(&[
        "-Wno-not-a-real-warning",
        "-Wno-error=not-a-real-warning",
        "--dump-ir",
        "a.c",
        "-o",
        "a.ll",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
