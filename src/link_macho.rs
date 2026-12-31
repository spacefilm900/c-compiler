//! Mach-O linking for the LLVM library path on macOS (PLAN.md step 21,
//! docs/LLVM_LIBRARY.md).
//!
//! hcc compiles each module to a Mach-O object through the LLVM library
//! and runs the system linker (`$HCC_LD`, else `ld`) itself. The link
//! line names the architecture, the SDK (`-isysroot`, else `$SDKROOT`,
//! else `xcrun --sdk macosx --show-sdk-path`), the platform and versions,
//! the compiler runtime when one is installed, and `libSystem`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::link_llvm::{on_path, tool, UserLink};
use crate::llvm_lib::Arch;
use crate::target::Target;

/// The linker, SDK and compiler runtime of this macOS system.
#[derive(Debug, Clone)]
pub(crate) struct Darwin {
    arch: Arch,
    linker: String,
    sdk: PathBuf,
    /// The SDK's version, for `-platform_version`.
    sdk_version: String,
    /// The minimum macOS version of the target.
    minimum: String,
    /// `libclang_rt.osx.a`, when a toolchain provides it.
    runtime: Option<PathBuf>,
}

/// Whether `target` is a macOS target, and its architecture and minimum
/// macOS version.
pub(crate) fn apple_target(target: Target) -> Option<(Arch, String)> {
    match target {
        Target::Arm64Apple {
            macos_major,
            macos_minor,
        } => Some((Arch::Aarch64, format!("{macos_major}.{macos_minor}"))),
        Target::X86_64Apple {
            macos_major,
            macos_minor,
        } => Some((Arch::X86_64, format!("{macos_major}.{macos_minor}"))),
        _ => None,
    }
}

/// The architecture's name in Mach-O linker and assembler options.
pub(crate) fn macho_arch(arch: Arch) -> &'static str {
    match arch {
        Arch::X86_64 => "x86_64",
        Arch::Aarch64 => "arm64",
    }
}

/// The value of `"Version"` in an SDK's `SDKSettings.json`, if it has one.
fn sdk_version(sdk: &Path) -> Option<String> {
    let text = std::fs::read_to_string(sdk.join("SDKSettings.json")).ok()?;
    let rest = &text[text.find("\"Version\"")? + "\"Version\"".len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let value = &rest[..rest.find('"')?];
    let ok = !value.is_empty() && value.chars().all(|c| c.is_ascii_digit() || c == '.');
    ok.then(|| value.to_string())
}

/// `libclang_rt.osx.a` under a `lib/clang` directory, newest first.
fn runtime_under(clang_lib: &Path) -> Option<PathBuf> {
    let mut versions: Vec<PathBuf> = std::fs::read_dir(clang_lib)
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    versions.sort_by_key(|dir| {
        let key: Vec<u32> = dir
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.split('.').map(|n| n.parse().unwrap_or(0)).collect())
            .unwrap_or_default();
        std::cmp::Reverse(key)
    });
    versions
        .into_iter()
        .map(|dir| dir.join("lib").join("darwin").join("libclang_rt.osx.a"))
        .find(|file| file.is_file())
}

/// The compiler runtime: from the toolchain that provides libLLVM, else
/// from Xcode or the Command Line Tools.
fn find_runtime(llvm_path: &Path) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(real) = std::fs::canonicalize(llvm_path) {
        if let Some(lib) = real.parent() {
            roots.push(lib.join("clang"));
        }
    }
    if let Some(developer) = Command::new("xcode-select")
        .arg("-p")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
    {
        roots.push(developer.join("Toolchains/XcodeDefault.xctoolchain/usr/lib/clang"));
        roots.push(developer.join("usr/lib/clang"));
    }
    roots.iter().find_map(|root| runtime_under(root))
}

impl Darwin {
    pub(crate) fn find(
        llvm_path: &Path,
        target: Target,
        sysroot: Option<&Path>,
    ) -> Result<Darwin, String> {
        let (arch, minimum) = apple_target(target)
            .ok_or_else(|| format!("{} is not a macOS target", target.name()))?;
        let linker = tool("HCC_LD", "ld");
        if on_path(&linker).is_none() {
            return Err(format!(
                "cannot find the linker '{linker}'; install the Xcode Command Line Tools, or set \
                 HCC_LD to a linker's path"
            ));
        }
        let sdk = crate::pp::apple_sdk(sysroot)
            .filter(|sdk| sdk.is_dir())
            .ok_or_else(|| {
                "cannot find the macOS SDK; install the Xcode Command Line Tools, or name the SDK \
                 with -isysroot or SDKROOT"
                    .to_string()
            })?;
        let sdk_version = sdk_version(&sdk).unwrap_or_else(|| minimum.clone());
        Ok(Darwin {
            arch,
            linker,
            sdk,
            sdk_version,
            minimum,
            runtime: find_runtime(llvm_path),
        })
    }

    pub(crate) fn arch(&self) -> Arch {
        self.arch
    }

    pub(crate) fn linker(&self) -> &str {
        &self.linker
    }

    /// The linker's command line for a macOS executable or dynamic library.
    pub(crate) fn link_args(&self, user: &UserLink, output: &str) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["-arch".into(), macho_arch(self.arch).into()];
        args.push("-syslibroot".into());
        args.push(self.sdk.clone().into());
        args.push("-platform_version".into());
        args.push("macos".into());
        args.push(self.minimum.as_str().into());
        args.push(self.sdk_version.as_str().into());
        if user.shared {
            args.push("-dylib".into());
            // As on Linux, a shared library may call back into the program
            // that loads it.
            args.push("-undefined".into());
            args.push("dynamic_lookup".into());
            if !user.has_install_name {
                args.push("-install_name".into());
                let name = Path::new(output)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| output.to_string());
                args.push(format!("@rpath/{name}").into());
            }
        }
        if user.export_dynamic {
            args.push("-export_dynamic".into());
        }
        args.push("-o".into());
        args.push(output.into());
        args.extend(user.dirs.iter().cloned());
        args.extend(user.items.iter().cloned());
        if let Some(runtime) = &self.runtime {
            args.push(runtime.clone().into());
        }
        args.push("-lSystem".into());
        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_sdk_version() {
        let dir = std::env::temp_dir().join(format!("hcc-sdk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SDKSettings.json"),
            "{\n  \"Version\": \"15.2\",\n  \"CanonicalName\": \"macosx15.2\"\n}\n",
        )
        .unwrap();
        assert_eq!(sdk_version(&dir), Some("15.2".to_string()));
        std::fs::write(dir.join("SDKSettings.json"), "{}").unwrap();
        assert_eq!(sdk_version(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn darwin_link_lines() {
        let darwin = Darwin {
            arch: Arch::Aarch64,
            linker: "ld".into(),
            sdk: "/SDK".into(),
            sdk_version: "26.0".into(),
            minimum: "11.0".into(),
            runtime: Some("/rt/libclang_rt.osx.a".into()),
        };
        let mut user = UserLink::default();
        user.dirs.push("-Llib".into());
        user.items.extend(["main.o".into(), "-lm".into()]);
        let args: Vec<String> = darwin
            .link_args(&user, "prog")
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "-arch",
                "arm64",
                "-syslibroot",
                "/SDK",
                "-platform_version",
                "macos",
                "11.0",
                "26.0",
                "-o",
                "prog",
                "-Llib",
                "main.o",
                "-lm",
                "/rt/libclang_rt.osx.a",
                "-lSystem"
            ]
        );
        user.shared = true;
        user.export_dynamic = true;
        let args: Vec<String> = darwin
            .link_args(&user, "build/libp.dylib")
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args
            .windows(2)
            .any(|w| w == ["-undefined", "dynamic_lookup"]));
        assert!(args.contains(&"-dylib".to_string()));
        assert!(args.contains(&"-export_dynamic".to_string()));
        assert!(args.contains(&"@rpath/libp.dylib".to_string()));

        // User-supplied -install_name suppresses the default @rpath name.
        let mut custom = UserLink {
            shared: true,
            has_install_name: true,
            ..Default::default()
        };
        custom.items.extend([
            "-install_name".into(),
            "/usr/local/lib/libz.1.dylib".into(),
            "-compatibility_version".into(),
            "1".into(),
            "-current_version".into(),
            "1.3.1".into(),
            "z.o".into(),
        ]);
        let args: Vec<String> = darwin
            .link_args(&custom, "libz.1.3.1.dylib")
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args.iter()
                .filter(|a| a.as_str() == "-install_name")
                .count(),
            1,
            "{args:?}"
        );
        assert!(args
            .windows(2)
            .any(|w| w == ["-install_name", "/usr/local/lib/libz.1.dylib"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["-compatibility_version", "1"]));
        assert!(args.windows(2).any(|w| w == ["-current_version", "1.3.1"]));
    }
}
